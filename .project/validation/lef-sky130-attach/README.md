# LEF macro widening — Sky130 attach/canonicalize exercise

Validation harness for the bounded LEF parser widening in
`rust/icstudio-project/src/lefdef.rs` (default-form macro `FOREIGN`, then
macro `PIN`/`PORT`/`POLYGON`/`ANTENNA*`/`SHAPE`).
Reproduce with:

```sh
.project/validation/lef-sky130-attach/exercise.sh
SKIP_BUILD=1 .project/validation/lef-sky130-attach/exercise.sh   # reuse an existing CLI binary
```

## Provenance / policy

- Input PDK data stays in the external root only:
  `~/.ciel/ciel/sky130/versions/354ca965b3ea7bc881dc849e27f00d1e1d7a2376/sky130A`
  (Sky130, Apache-2.0). No Sky130 file is vendored into this repository;
  the script reads the two macro LEFs in place from that root and deletes
  its scratch project on exit.
- SHA-256 measured by the script:
  - `sky130_fd_sc_hd.lef` (1,888,831 bytes):
    `07836652e4cd940f141a6330c6d8645d9220dba8fb6fa899dd0cf91ccad0940d`
  - `sky130_fd_pr.lef` (5,494,165 bytes):
    `53b6db36b6c480ea18344265edc9fe78cbc4725e5bf73218bc78f8a96c2cd908`

## Statement census (measured, iterative)

Method: ran the pre-widening parser (`icstudio-cli lef technology`) on each
original file, noted the first named refusal, removed that statement kind
in a scratch copy, and re-ran; plus a context-aware structural census of
both files (TOP/MACRO/PIN/PORT/OBS). Results:

| File | macros | 1st refusal (before) | after removing it | further blockers |
|---|---:|---|---|---|
| `sky130_fd_sc_hd.lef` | 437 | `FOREIGN` line 7 | `PIN` line 12 (in tmp copy) | no `LAYER` declarations at all (macro-only LEF): `unknown layer 'li1' in OBS …` |
| `sky130_fd_pr.lef` | 288 | `FOREIGN` line 23 | `PIN` line 26 (in tmp copy) | `POLYGON` in `OBS` (1,998 lines; +5 in pin `PORT`s), then undeclared layers |

Post-PIN/POLYGON-widening (this slice): both originals parse in full and
refuse only at the undeclared-layer check — fd_sc_hd at line 17
(`unknown layer 'li1' in PORT of PIN 'A1_N' …`), fd_pr at line 28
(`unknown layer 'met2' in PORT of PIN 'C0' …`). There is no tech LEF in the
ciel tree to declare those layers: the tree holds 24 `*.lef` files, all
macro LEFs, and a content search for `LAYER <name>` declarations /
`TYPE ROUTING` finds none (`*tech*.lef` by name also finds none).

Statement kinds present, by context (structural census):

- TOP: `VERSION`, `BUSBITCHARS`, `DIVIDERCHAR`, `NOWIREEXTENSIONATPIN`
  (already ignored singleton), `MACRO`, `END LIBRARY`. No `LAYER`/`VIA`/
  `SITE` sections in either file.
- MACRO: `CLASS`, `FOREIGN`, `ORIGIN`, `SIZE`, `SYMMETRY` (fd_sc_hd only),
  `SITE` (name only; fd_sc_hd only), `PIN`, `OBS` — all but `FOREIGN`/`PIN`
  already supported or skipped (`SYMMETRY`).
- PIN: `DIRECTION`, `USE`, `SHAPE`, `ANTENNAGATEAREA`, `ANTENNADIFFAREA`,
  `PORT` → `LAYER`/`RECT`(/`POLYGON` in fd_pr).
- OBS: `LAYER`, `RECT`, `POLYGON` (fd_pr only).
- Not present in either file: `EEQ`, `LEQ`, `PROPERTY`, `DENSITY`,
  `TAPERRULE`, top-level `SITE`.

### PIN/POLYGON census (measured, context-aware)

| Kind | fd_sc_hd | fd_pr | Notes |
|---|---:|---:|---|
| `PIN` blocks | 3,526 | 974 | fd_pr pins are mostly bare `PORT` (no `DIRECTION`/`USE`) |
| `PORT` blocks | 3,544 | 1,247 | multi-`PORT` pins exist in both |
| `DIRECTION` | 3,526 | 0 | sc_hd: INPUT 1,311 / INOUT 1,761 / OUTPUT 454 |
| `USE` | 3,526 | 5 | sc_hd: SIGNAL 1,696 / GROUND 865 / POWER 896 / CLOCK 69; fd_pr: GROUND 3 / POWER 2 |
| `SHAPE` | 897 | 0 | all `SHAPE ABUTMENT ;` |
| `ANTENNAGATEAREA` | 1,314 | 280 | pure `<number> ;` form |
| `ANTENNADIFFAREA` | 450 | 564 | pure `<number> ;` form |
| other `ANTENNA*` | 0 | 0 | no `ANTENNAPARTIALMETALAREA` etc. in either file |
| `RECT` in `PORT` | 7,512 | 6,931 | |
| `POLYGON` in `PORT` | 0 | 5 | all in pin `PSUB` |
| `RECT` in `OBS` | 27,094 | 90,886 | |
| `POLYGON` in `OBS` | 0 | 1,998 | every one of the 2,003 polygons (OBS+PORT) has exactly 3 points |

Model decision (measurement-driven): the layout model already has
`Geometry::Polygon(Vec<(i64,i64)>)` (≥3 points validated), so `POLYGON` in
`OBS` converts without any layout/schema change. `LefMacro::obs` keeps its
pre-existing `Vec<LefObsRect>` shape (existing consumers/tests read
`obs[i].rect`); polygons are a sibling `obs_polygons: Vec<LefObsPolygon>`.
Pins are a separate `LefPin` model (`direction`/`use_`/`shape` as written,
`antenna` raw, `ports` grouped) because layout shapes have no pin tag:
pin shapes are retained and re-emitted by `write_lef` but are **not**
emitted by `to_layout` (which still emits OBS only, now rects+polygons).
`ANTENNA*` statements in these files are pure numbers, so they are stored
raw as `(kind, area, optional layer)` — no silent drop, no rule evaluated.
`SHAPE` is stored as its string value for the same reason.

### `FOREIGN` evidence

All 877 `FOREIGN` statements across the ciel sky130A macro LEF tree are
name-only (`FOREIGN <macro name> ;`, no point/orientation; verified by
grep over `libs.ref/*/lef/*.lef` — no multi-token form occurs). In the two
exercised files: fd_sc_hd 437/437 and fd_pr 288/288 such statements, each
naming its own macro. Per the public LEF/DEF reference, `FOREIGN` syntax is
`FOREIGN foreignCellName [ pt [ orient ] ]` where the optional point is the
macro origin's offset from the foreign (GDSII) origin (default `0 0`) and
the optional orientation is the foreign cell's orientation when the macro
is north (default `N`). It describes correspondence to an external foreign
cell; it does not move LEF macro (`OBS`/`PIN`) coordinates, which are
written in macro coordinates and stored as-is by this parser
(`LefMacro` keeps `class`/`size`/`origin`/`site`/`obs`/`obs_polygons`/`pins`;
`to_layout` scales `OBS` rects and polygons exactly as written).

## Dispositions

| Kind | Disposition | Justification |
|---|---|---|
| `FOREIGN` name-only / `(0 0)` / `N` | **widened**: accepted, skipped, censused in `LefLibrary::skipped` | Default offset/orientation; foreign-cell name is never resolved by this subset; cannot change parsed OBS geometry/connectivity. Dropped by `write_lef` (documented transform loss). |
| `FOREIGN` non-zero pt or non-`N` orient | named refusal | That is the macro↔foreign-cell placement correspondence — geometry-affecting for any foreign-cell consumer; not modelled, never silently dropped. |
| `PIN` (+`PORT`/`DIRECTION`/`USE`/`SHAPE`/`ANTENNA*`) | **widened**: retained in `LefPin`, re-emitted by `write_lef` | Port shapes are connectivity geometry and must not be dropped; `ANTENNA*` stored raw `(kind, area, layer?)`, `SHAPE` stored as string. Duplicate pin names, `RECT`/`POLYGON` before `LAYER`, and unmodelled pin statements (`MUSTJOIN`, …) are named refusals. Not emitted to layout (no pin tag there). |
| `POLYGON` in `OBS`/`PORT` | **widened**: retained (`obs_polygons` / `LefShape::Polygon`), ≥3 points required | Layout `Geometry::Polygon` already exists, so OBS polygons convert in `to_layout` with no schema change. Fewer than 3 points or an odd coordinate count is a named refusal. |
| `SYMMETRY` | already skipped (pre-existing); now censused | Placement-flip constraint, not extracted geometry. |
| `EEQ`/`LEQ` (absent here) | named refusal (unchanged) | Electrical-equivalence/pin-correspondence semantics; unmodelled. |
| top-level `SITE`, `PROPERTY`, unknown statements | named refusal (unchanged) | Site geometry / arbitrary properties can carry geometry rules. |
| undeclared OBS/PORT layers (file shape, not a statement) | error: `unknown layer '…' in OBS/PORT of …` | Macro-only LEFs declare no layers and the ciel tree has no tech LEF; a technology attach needs layer declarations in the same file (one file per technology), supplied by the labelled synthetic wrapper. |

API decision: `LefLibrary` gained `pub skipped: Vec<String>` (one
uppercased kind per skipped occurrence, file order). A repo-wide grep
found no `LefLibrary { … }` literal outside `lefdef.rs` (parser init plus
two in-file test literals, updated), so no in-repo caller breaks. The
census is excluded from `PartialEq`: `write_lef` never emits skipped
statements, so a canonical re-parse has an empty census and must still
compare equal to the original model.

## Real exercise (measured outputs, PIN/POLYGON slice)

Original files through `technology import` (post-widening CLI). Both files
now parse in full — every `PIN`/`PORT`/`POLYGON`/`ANTENNA*` statement is
accepted — and refuse only at the post-parse undeclared-layer check
(`technology import` is one file per technology, and the ciel tree has no
tech LEF to supply declarations; see the census notes above):

```text
icstudio: invalid lef library '…/sky130_fd_sc_hd.lef': line 17: unknown layer 'li1' in PORT of PIN 'A1_N' in MACRO 'sky130_fd_sc_hd__a2bb2o_1'   [exit 1]
icstudio: invalid lef library '…/sky130_fd_pr.lef': line 28: unknown layer 'met2' in PORT of PIN 'C0' in MACRO 'sky130_fd_pr__cap_vpp_02p4x04p6_m1m2_noshield'   [exit 1]
{"technologies":[]}
```

The script therefore builds a labelled scratch wrapper per file that
prepends synthetic `TYPE ROUTING` declarations for every layer referenced
by `OBS`/pin `PORT`s (13 layers for fd_sc_hd incl. `nwell`, which only pin
PORTs reference; 12 for fd_pr) and strips **nothing**. Wrapper results
(final full run, script rebuilt `icstudio-cli`, exit 0 end to end):

```text
fd_sc_hd wrapper (1,889,312 bytes in):
  import       {"name":"sky130-fdsc","layers":13,"vias":0,"macros":437,"dbuPerMicron":1000}
  canonicalize {"name":"sky130-fdsc",…,"layers":13,"forced":false}   → sky130-fdsc.ictech (349 bytes)
  export       bytes=1686677, layers=13, vias=0, macros=437
  attach       {"attached":"sky130-fdsc","exists":true}
fd_pr wrapper (5,494,607 bytes in):
  import       {"name":"sky130-fdpr","layers":12,"vias":0,"macros":288,"dbuPerMicron":1000}
  canonicalize {"name":"sky130-fdpr",…,"layers":12,"forced":false}   → sky130-fdpr.ictech (323 bytes)
  export       bytes=3616045, layers=12, vias=0, macros=288
  attach       {"attached":"sky130-fdpr","exists":true}
stored: sky130-fdsc.lef 1,686,677 B · sky130-fdpr.lef 3,616,045 B · .rev sidecars 1 B each
exported counts: fd_sc_hd PIN=3526 POLYGON=0    ANTENNA=1764 RECT=34606
                 fd_pr    PIN=974  POLYGON=2003 ANTENNA=844  RECT=97817
```

Exported `PIN`/`POLYGON`/`ANTENNA`/`RECT` counts match the originals
exactly (fd_sc_hd RECT 34,606 = 27,094 OBS + 7,512 PORT; fd_pr RECT 97,817
= 90,886 + 6,931; POLYGON 2,003 = 1,998 OBS + 5 PORT), and `FOREIGN` count
in each export is 0 (skipped statements are dropped, as before). Pins
parsed: 3,526 / 974; polygons parsed: 0 / 2,003; antenna statements
retained raw: 1,764 / 844. `SKIP_BUILD=1` exists only to reuse an existing
binary; it was not needed for the recorded numbers.

### History: FOREIGN-era exercise

Before the PIN/POLYGON slice the originals refused at `PIN` (fd_sc_hd
line 12, fd_pr line 26) and the script's wrappers stripped PIN blocks
(and, for fd_pr, POLYGON lines) before prepending declarations for the 12
layers each stripped wrapper's OBS referenced. Those stripped wrappers
imported/canonicalized/exported/attached at 1,187,647 / 4,859,461 bytes in
and 1,017,592 / 3,169,687 bytes out, with 0 pins parsed by construction.
That history is superseded by the prepend-only wrappers above.

## S0 tolerance + retention — tech LEF exercise (measured)

Slice: top-level `SITE` / `VIARULE ... GENERATE` / `PROPERTYDEFINITIONS`
record-skips, `TYPE OVERLAP` (excluded before layer indexing like
`MASTERSLICE`), retained `LAYER` statements (`MINWIDTH`, `SPACINGTABLE`,
`MINENCLOSEDAREA`, `ENCLOSURE BELOW`/`ABOVE`), enumerated skip-recorded
`LAYER` statements (unknown `LAYER` statements still refuse by name), and
`VIA name DEFAULT` retention. New model fields:
`LefLayer::{min_width, spacing_table, min_enclosed_area, enclosure_below,
enclosure_above}`, `LefSpacingTable { rows: Vec<(f64, Vec<(f64, f64)>)> }`,
`LefVia::is_default`. Canonical writer order per layer: `TYPE`, `WIDTH`,
`MINWIDTH`, `SPACING`, `SPACINGTABLE`, `PITCH`, `DIRECTION`,
`MINENCLOSEDAREA`, `ENCLOSURE BELOW`, `ENCLOSURE ABOVE`,
`RESISTANCE RPERSQ`, `CAPACITANCE CPERSQDIST` (new statements only when
present, so layers without them serialize byte-identically to before).

Inputs (read in place from the external root only; nothing vendored):

| File | bytes | lines | SHA-256 |
|---|---:|---:|---|
| `sky130_fd_sc_hd__nom.tlef` | 18,167 | 801 | `5de46c6f7c2cf82599b93d30a6459465f770f63c85b36182c672782219938519` |
| `sky130_fd_sc_hvl__nom.tlef` | 17,764 | 781 | `f8a0b5c9a5c248f8fc64d041a93778093555fc151b94566a8582c6835b52c757` |

Method: built `icstudio-cli`, ran `technology import` on each original
`.tlef` into a scratch project (deleted on completion), then
`canonicalize` + `export`, and re-imported each export (6750 / 6856 bytes,
same counts) to prove the canonical bytes re-parse. Census kinds/counts
below are the parser's `LefLibrary::skipped` census measured with a
throwaway harness reading the files in place (harness deleted; not
committed), cross-checked against structural statement counts in the
files. Both files also round-trip in-process (`write_lef` → re-parse
equals the original model, census empty on the canonical form).

```text
import hd   {"name":"sky130-hd-nom","layers":14,"vias":25,"macros":0,"dbuPerMicron":1000}
import hvl  {"name":"sky130-hvl-nom","layers":14,"vias":25,"macros":0,"dbuPerMicron":1000}
canonicalize hd   {"name":"sky130-hd-nom",…,"layers":12,"forced":false}
canonicalize hvl  {"name":"sky130-hvl-nom",…,"layers":12,"forced":false}
export hd   bytes=6750, layers=14, vias=25, macros=0
export hvl  bytes=6856, layers=14, vias=25, macros=0
```

(canonicalize reports 12 because the 2 `MASTERSLICE` layers are excluded
by the technology conversion; the stored LEF keeps all 14.)

Parser census (skipped kinds, occurrences; `TIME`/`CAPACITANCE`/
`RESISTANCE` are the pre-existing non-`DATABASE` `UNITS` categories):

| Kind | hd | hvl | Kind | hd | hvl |
|---|---:|---:|---|---:|---:|
| `TIME` | 1 | 1 | `OFFSET` | 6 | 0 |
| `CAPACITANCE` (UNITS) | 1 | 1 | `AREA` | 6 | 6 |
| `RESISTANCE` (UNITS) | 1 | 1 | `THICKNESS` | 6 | 6 |
| `MANUFACTURINGGRID` | 1 | 1 | `EDGECAPACITANCE` | 6 | 6 |
| `USEMINSPACING` | 1 | 1 | `ANTENNAMODEL` | 6 | 0 |
| `PROPERTYDEFINITIONS` | 1 | 1 | `ANTENNADIFFSIDEAREARATIO` | 6 | 6 |
| `SITE` | 2 | 2 | `ANTENNADIFFAREARATIO` | 5 | 5 |
| `PROPERTY` (in LAYER) | 2 | 2 | `DCCURRENTDENSITY` | 10 | 10 |
| `ACCURRENTDENSITY` | 5 | 5 | `MAXIMUMDENSITY` | 4 | 0 |
| `DENSITYCHECKWINDOW` | 4 | 0 | `DENSITYCHECKSTEP` | 4 | 0 |
| `VIARULE` | 25 | 25 | **total skipped** | **103** | **79** |

Retained on parse (layers carrying the statement):

| Field | hd | hvl |
|---|---:|---:|
| layers (6 ROUTING / 6 CUT / 2 MASTERSLICE) | 14 | 14 |
| `MINWIDTH` | 0 | 6 |
| `SPACINGTABLE` (single-row `PARALLELRUNLENGTH 0`) | 6 | 6 |
| `MINENCLOSEDAREA` (layers; statements) | 2 (2) | 2 (4) |
| `ENCLOSURE BELOW` / `ENCLOSURE ABOVE` | 5 / 5 | 5 / 5 |
| `CAPACITANCE CPERSQDIST` (retained, pre-existing form) | 6 | 6 |
| `VIA … DEFAULT` (of 25 vias; macros 0) | 25 | 25 |

Export counts confirm retention/drop: hd export has `SPACINGTABLE`=6,
`MINENCLOSEDAREA`=2, `ENCLOSURE BELOW`/`ABOVE`=5/5, `VIA … DEFAULT`=25,
and `VIARULE`/`PROPERTYDEFINITIONS`/`SITE`/`OFFSET`/`ANTENNA`=0; hvl
export is the same plus `MINWIDTH`=6.

Measured corrections to the research brief this slice was given:

- Neither `__nom` file contains a `TYPE OVERLAP` layer (types are
  6 ROUTING / 6 CUT / 2 MASTERSLICE in both). `OVERLAP` is implemented
  and synthetic-tested (excluded before indexing; inserting OVERLAP
  layers does not renumber existing layers), but it is **not** exercised
  by these two files.
- `MINWIDTH` occurs only in hvl (6 routing layers), not in hd and not 7.
- `ENCLOSURE BELOW`/`ABOVE` values are mostly non-zero (only mcon
  `BELOW 0 0` is zero); they are retained verbatim, consumed by no
  generator rule in this slice.
- hvl repeats `MINENCLOSEDAREA 0.14` verbatim on met1/met2 (4 statements,
  2 layers). An identical repeat is tolerated; a differing repeat is a
  named refusal (documented in the module docs).
- hd carries three further layer statements the brief did not list —
  `MAXIMUMDENSITY`, `DENSITYCHECKWINDOW`, `DENSITYCHECKSTEP` (4 each) —
  without enumerated skips for which hd cannot parse at all. They are
  skip-recorded like the other enumerated kinds, and
  `ANTENNAMODEL` is censused under the layer-level `ANTENNA*` prefix.

`VIARULE … GENERATE` remains record-skip only in this slice (25 per
file, dropped by `write_lef`): no via-rule model is retained yet, and the
census is what makes that loss visible. The original macro LEFs are
unchanged by this slice and still refuse at the undeclared-layer check
(fd_sc_hd: `line 17: unknown layer 'li1' in PORT of PIN 'A1_N' …`,
exit 1) — merging tech + macro LEFs is the next slice.

Gates (targeted project crate only; workspace tests were not run):
`cargo test -p icstudio-project` — 256 lib + 47 integration tests pass
(including the 16 new synthetic tests in
`rust/icstudio-project/tests/lef_tech_widening.rs`, which assert the
census order above on a tech-shaped inline fixture, spacing-table
round-trips, MINWIDTH/MINENCLOSEDAREA/ENCLOSURE retention, VIA DEFAULT,
OVERLAP numbering invariance, the old-style byte-identical golden, and
the remaining named refusals); `cargo clippy -p icstudio-project
--all-targets` clean; `rustfmt --edition 2024 --check` clean on
`lefdef.rs` and the new test file.

## T1 tech-seeded merged import — Sky130 hd exercise (measured)

Slice: design (b), a merge of *parsed* libraries (never text concatenation —
the first file's `END LIBRARY` breaks that). Core API:
`LefLibrary::merge_tech(self, tech: LefLibrary) -> Result<LefLibrary, LefDefError>`
(the receiver is the macro library, parsed with the new
`LefLibrary::parse_without_layer_validation` /
`parse_lef_without_layer_validation`, because a macro-only LEF declares no
layers and strict `parse_lef` refuses it at its first undeclared layer).
Merged order: tech layers/vias first (tech file order), then any the macro
file declared; macros are the macro file's; the `skipped` census is
tech-then-macro. Named refusals: a layer/via name declared in both files
(`duplicate layer '<name>' declared in both technology and macro libraries`,
likewise `duplicate via …`), differing declared `DATABASE MICRONS` (and
non-default `BUSBITCHARS`/`DIVIDERCHAR`) values, and a technology library
declaring macros. The parser defaults (`1000`, `"[]"`, `"/"`) stand for
“undeclared”, so a single declared side wins. `merge_tech` itself does not
validate layer references: the store's `write_lef` serialization refuses a
still-undeclared layer by name before anything is written, exactly as a
single-file import refuses it today. CLI mirrors with
`technology import/update --tech-input FILE` (requires `--input`, the macro
LEF; a technology-only file is still passed as `--input` alone) and MCP with
the optional `techInput` property on `technology.import`/`technology.update`
(same project-relative validator as `path`). Import/update summaries gain no
new keys: `layers`/`vias`/`macros`/`dbuPerMicron` are the merged counts.
ONE tech + ONE macro file per import in this slice.

Exercise (section 4 of `exercise.sh`, final full run, exit 0; scratch project
deleted on exit; both files read in place, nothing vendored). The script
verifies the premise first: `sky130_fd_sc_hd.lef` declares 0 `LAYER`s
(`grep -c '^LAYER'`), so the merged 14 layers come entirely from the tech
file (`sky130_fd_sc_hd__nom.tlef`, 18,167 bytes, SHA-256
`5de46c6f7c2cf82599b93d30a6459465f770f63c85b36182c672782219938519` — the same
file/hash as the S0 table above; 14 `LAYER` + 25 `VIA` declarations):

```text
import merged     {"name":"sky130-merged","layers":14,"vias":25,"macros":437,"dbuPerMicron":1000}
canonicalize      {"name":"sky130-merged",…,"layers":12,"forced":false}   → sky130-merged.ictech (477 bytes)
export            bytes=1692841, layers=14, vias=25, macros=437
re-import export  {"name":"sky130-merged-reimport","layers":14,"vias":25,"macros":437,"dbuPerMicron":1000}
update (rev 1→2)  {"name":"sky130-merged","revision":2,"layers":14,"vias":25,"macros":437,"dbuPerMicron":1000}
attach            {"attached":"sky130-merged","exists":true}
stored: sky130-merged.lef 1,692,841 B (= the export) · sky130-merged-reimport.lef 1,692,841 B
merged export counts: PIN=3526 POLYGON=0 ANTENNA=1764 RECT=34681 FOREIGN=0
```

(canonicalize reports 12 because the 2 `MASTERSLICE` layers are excluded by
the technology conversion; the stored/exported LEF keeps all 14. Export
`RECT`=34,681 is the macro file's 34,606 plus the tech file's 75 via rects;
`PIN`/`ANTENNA` match the original macro file exactly, and the single-file
re-import of the export reports identical counts, proving the merged
canonical bytes are self-contained.)

This supersedes the S0 section's closing note (“merging tech + macro LEFs is
the next slice”): the original macro LEFs still refuse single-file import at
the undeclared-layer check (section 1 of the script, unchanged), but the
same files now import merged with the real hd tech LEF — no synthetic
wrapper needed for this pair. The section-2 wrappers remain as history for
the pre-merge slices, and sections 1–3 of the script are unchanged.

## T2 generated-deck slices — CUT emission, spacing-table base cell, MINWIDTH (measured)

Slice: the opt-in `LefLibrary::drc_deck_text` generator in
`rust/icstudio-project/src/lefdef.rs` now also emits for `CUT` layers
(width/spacing only — `ENCLOSURE`/`MINENCLOSEDAREA` still generate no
rule, revising the recorded CUT-exclusion decision in the module docs),
emits one interim base-cell `min_spacing` for a `ROUTING` layer that has
a `SPACINGTABLE` but no plain `SPACING` (minimum spacing cell over all
rows×columns; partial by construction — it misses width-dependent
widening, and a full spacing-table engine kind is a later slice), keeps
the plain scalar when `SPACING` is present (scalar precedence, table
ignored), and takes `min_width` from `MINWIDTH` when present else
`WIDTH` (one `min_width` per layer). An empty table (parser/writer
refuse both; hand-built models only) generates no spacing rule. The
layer-line guard is unchanged in kind: a layer line is emitted only
when at least one of its rules survives. New synthetic tests:
`rust/icstudio-project/tests/lef_drc_generation.rs` (11 tests). No CLI
code changed (only its generated-deck doc paragraph); the deck flows
through the unchanged `drc run --rules-from-attached` compile/run path.
Workspace tests were not run; gates are the targeted project+CLI runs
recorded at the end of this section.

Synthetic deck sample (measured; `met1` routing scalar, `mcon` CUT with
enclosure statements that generate nothing, at 1000 DBU/µm):

```text
ICSTUDIO_DRC	1
layer	met1	1	0
rule	met1.WIDTH	min_width	met1	140
rule	met1.SPACE	min_spacing	met1	met1	140
layer	mcon	2	1
rule	mcon.WIDTH	min_width	mcon	170
rule	mcon.SPACE	min_spacing	mcon	mcon	190
```

Real merged sky130-hd deck (measured by calling `drc_deck_text(1000)`
on the in-place `sky130_fd_sc_hd__nom.tlef` via a temporary probe test,
deleted after capture; nothing vendored). 11 layer lines, 22 rules —
10 of them CUT rules (`mcon`, `via`, `via2`, `via3`, `via4` ×2);
`licon` (CUT, no `WIDTH`/`SPACING`) emits nothing; every routing layer's
`SPACE` value is its spacing-table base cell (no routing layer in this
file declares a plain `SPACING`), e.g. `met1.SPACE … 140` from cells
0.14/0.28:

```text
ICSTUDIO_DRC	1
layer	li1	2	1
rule	li1.WIDTH	min_width	li1	170
rule	li1.SPACE	min_spacing	li1	li1	170
layer	mcon	3	2
rule	mcon.WIDTH	min_width	mcon	170
rule	mcon.SPACE	min_spacing	mcon	mcon	190
layer	met1	4	3
rule	met1.WIDTH	min_width	met1	140
rule	met1.SPACE	min_spacing	met1	met1	140
layer	via	5	4
rule	via.WIDTH	min_width	via	150
rule	via.SPACE	min_spacing	via	via	170
layer	met2	6	5
rule	met2.WIDTH	min_width	met2	140
rule	met2.SPACE	min_spacing	met2	met2	140
layer	via2	7	6
rule	via2.WIDTH	min_width	via2	200
rule	via2.SPACE	min_spacing	via2	via2	200
layer	met3	8	7
rule	met3.WIDTH	min_width	met3	300
rule	met3.SPACE	min_spacing	met3	met3	300
layer	via3	9	8
rule	via3.WIDTH	min_width	via3	200
rule	via3.SPACE	min_spacing	via3	via3	200
layer	met4	10	9
rule	met4.WIDTH	min_width	met4	300
rule	met4.SPACE	min_spacing	met4	met4	300
layer	via4	11	10
rule	via4.WIDTH	min_width	via4	800
rule	via4.SPACE	min_spacing	via4	via4	800
layer	met5	12	11
rule	met5.WIDTH	min_width	met5	1600
rule	met5.SPACE	min_spacing	met5	met5	1600
```

The hvl `__nom` file (the one carrying `MINWIDTH`, equal to `WIDTH` on
its 6 routing layers) generates the identical 22-rule deck values —
`MINWIDTH` precedence is byte-identical there, as designed.

Harness section 5 of `exercise.sh` (full run, exit 0; sections 1–4
unchanged and re-verified in the same run) exercises the merged tech
through the CLI on a scratch `t2probe` layout (1e-9 m/DBU; three met1
rects with edge gaps 139 and 140 DBU, one 100×100 mcon CUT rect;
`layout create` + `layout patch` add_rectangle, then
`drc run --rules-from-attached` against the attached `sky130-merged`):

```text
{"layout":"t2probe","checkedRules":22,"checkedShapes":4,"violationCount":2,"byRule":{"mcon.WIDTH":1,"met1.SPACE":1},…}
  mcon.WIDTH  "min_width: merged region of 1 shape(s) is narrower than 170 DBU"
  met1.SPACE  "min_spacing: shapes on met1 and met1 are closer than 140 DBU"
```

Exactly the 139-gap pair violates and the 140-gap pair is clean, which
pins the met1 base-cell threshold at 140 DBU through the engine; the
`mcon.WIDTH` violation proves a CUT rule compiled and ran. No CLI
surface prints the generated deck text itself (the persisted report
carries only counts/run-id), so the deck text above is the
library-level measurement and the CLI JSON is the flow measurement.

Gates (targeted project+CLI only; workspace tests were not run):
`cargo test -p icstudio-project` — 260 lib + 58 integration tests pass
(incl. the 11 new `lef_drc_generation` tests and the updated in-file
deck tests in `lefdef.rs`); `cargo clippy -p icstudio-project
-p icstudio-cli --all-targets` — no warnings in either crate (2
warnings in the unrelated, concurrently edited `icstudio-spice`);
`rustfmt --edition 2024 --check` clean on `lefdef.rs` and the new test
file. `cargo test -p icstudio-cli drc` — 5 passed, 3 failed, each
solely on `checkedRules` 5 vs the old 3 (the fixture's CUT `via1` now
emits its 2 rules; violation counts unchanged): those CLI test
expectations sit outside this slice's file scope and need the
mechanical 3→5 update (plus the explicit-deck text in the first test);
the generated-deck flow itself (compile/run/persist, explicit-deck
parity path, refusal paths) is verified unchanged by the 5 passing
tests and harness section 5 above. MCP/UI generated-deck doc
paragraphs and their count expectations likewise remain follow-ups
outside this slice.

## S3 VIARULE model + enclosure generation (measured)

Slice: `VIARULE name GENERATE` blocks are now parsed into the retained
`LefViaRule` model in `rust/icstudio-project/src/lefdef.rs`
(`LefLibrary::viarules`, in file order; carried tech-first by
`merge_tech` with a duplicate-name refusal; emitted by `write_lef`
after the `VIA` blocks and before the macros). Fields:
`{ name, generate, cut_layer: Option<String>,
rects: Vec<(x1, y1, x2, y2)>, spacing_by: Option<(x, y)>,
enclosures: Vec<(layer, across, along)> }`. Parser grammar, exactly as
measured in the local `sky130_fd_sc_hd__nom.tlef` (read in place,
nothing vendored): each block is one or more `LAYER <enclosing> ;` +
`ENCLOSURE <ex> <ey> ;` pairs, then `LAYER <cut> ;` + `RECT ... ;`(s),
then optional `SPACING <x> BY <y> ;`, then `END <name>` (`END VIARULE`
still accepted as alias; mismatched/unterminated ends remain named
refusals). `RECT`s confined to a second layer, a `SPACING` without
`BY`, a duplicate `SPACING`, or any other statement (e.g. `WIDTH`,
which occurs 0 times in these blocks) are named refusals. Writer
canonical order (documented in the module docs): all enclosure
`LAYER`/`ENCLOSURE` pairs in stored order, then the cut
`LAYER`/`RECT` group, then `SPACING ... BY ...` — a source file that
interleaves the groups canonicalizes to this order and re-parses to
the same model.

Measured corrections to the research brief given to this slice:

- The local hd (and hvl) `__nom.tlef` carries **25** `VIARULE` blocks,
  not 30: 5 via pairs × 5 variants (`L1M1`, `M1M2`, `M2M3`, `M3M4`,
  `M4M5`, each `_PR`/`_PR_R`/`_PR_M`/`_PR_MR`/`_PR_C`), matching the S0
  census above. All 24 `*.tlef` files under the local ciel sky130 tree
  (hd/hvl × nom/min/max(+rram) × sky130A/B) carry 25/25 `GENERATE`
  blocks: the non-`GENERATE` explicit-rect form occurs **0** times, so
  it is a named refusal (`expected GENERATE ... only the GENERATE
  form is retained`), never a silent drop, and a hand-built
  `generate: false` is refused by the writer.
- No `WIDTH` statement occurs inside any measured `VIARULE` block
  (block statement census: `LAYER` 75, `ENCLOSURE` 50, `RECT` 25,
  `SPACING` 25 per hd file).

Census change: parsed `VIARULE` blocks no longer add `"VIARULE"`
entries to `LefLibrary::skipped` (hd file: 25 entries gone, total
skipped 103 → 78); the writer now emits the blocks back (25 in the
merged export below).

Generator decisions (`drc_deck_text`, module docs carry the full
text):

- **Isotropic-min enclosure collapse.** The engine's `enclosure` kind
  takes one margin for all sides, rule fields `(enclosing, enclosed)`
  (verified in `icstudio-drc/src/deck.rs`). Variants naming the same
  `(enclosing, cut)` pair collapse to `min` over variants and both
  axes of their anisotropic `ENCLOSURE ex ey`, scaled once. Sound:
  geometry satisfying any one variant's `(ex, ey)` satisfies this
  minimum on every side, so the rule never flags compliant geometry.
  Incomplete by exactly the axis gap: e.g. Sky130 `met1`/`via` variants
  require `(0.085, 0.055)` or swapped; the pair emits 0.055, so a
  0.07 x-margin shortfall against the 0.085 variant is missed.
  Rules are named `<cut>.ENC_<enclosing>`, emitted after all
  per-layer width/spacing rules ordered by (enclosed, enclosing)
  included index; a layer participating in a surviving pair emits its
  `layer` line even with no width/spacing rule. Only
  `ROUTING` enclosing × `CUT` enclosed pairs generate; a pair
  collapsing to 0 emits nothing.
- **CUT-layer `ENCLOSURE BELOW`/`ABOVE`: included.** Deterministic
  adjacency inference: `BELOW` = previous included layer in file
  order, `ABOVE` = next included layer, generated only when that
  neighbour exists and is `ROUTING` (absent or CUT neighbour ⇒ that
  side generates nothing; retention only). Evidence in the measured
  hd stack (included order `licon, li1, mcon, met1, via, met2, via2,
  met3, via3, met4, via4, met5`): every CUT-derived pair and axis
  minimum coincides with an independently named VIARULE pair —
  `mcon` below `li1` 0/above `met1` 0.03, `via` below `met1`
  0.055/above `met2` 0.055, `via2` below `met2` 0.04/above `met3`
  0.065, `via3` below `met3` 0.06/above `met4` 0.065, `via4` below
  `met4` 0.19/above `met5` 0.31 — so in Sky130 the CUT candidates
  change no emitted value (the same collapse without them is
  identical), while covering files that carry only CUT enclosures.
  The inference (included file order = stack order) is documented
  with the deck's numbering-provenance caveat.
- **VIARULE `SPACING x BY y` → CUT spacing, last tier only.**
  Precedence per layer is scalar `SPACING` > present `SPACINGTABLE`
  (routing interim base cell; a present table blocks the VIARULE tier
  even on CUT, where the table itself emits nothing) > VIARULE
  envelope `min` over variants and axes, scaled once — the same
  never-over-flag weakening. Exactly one `<cut>.SPACE` rule ever
  emits. In Sky130 every CUT layer already has a scalar (mcon 0.19,
  via 0.17, via2/via3 0.2, via4 0.8), so VIARULE spacing (0.36/0.32/
  0.4/0.4/1.6) adds nothing: the real deck's CUT `SPACE` values below
  are the scalars, unchanged from T2.
- **Byte-identity constraint.** With no VIARULE data and no surviving
  enclosure pair, the deck is byte-identical to T2 (the 22-rule deck
  is a strict prefix; enclosure rules append after it). The T2
  synthetic golden shape (met1 + mcon with `BELOW 0 0` and no layer
  above) still emits no enclosure rule.

Real merged sky130-hd deck (measured by calling `drc_deck_text(1000)`
on the in-place `sky130_fd_sc_hd__nom.tlef` via a temporary probe
test, deleted after capture; nothing vendored). Parses 25 VIARULEs,
0 `VIARULE` census entries, writer round-trips to the same model.
11 layer lines, 31 rules = T2's 22 width/spacing rules + 9 enclosure
rules. Pair collapse table (µm minima; the `(li1, mcon)` 0.0 pair
emits no rule, `licon` still emits nothing):

```text
ICSTUDIO_DRC	1
layer	li1	2	1
rule	li1.WIDTH	min_width	li1	170
rule	li1.SPACE	min_spacing	li1	li1	170
layer	mcon	3	2
rule	mcon.WIDTH	min_width	mcon	170
rule	mcon.SPACE	min_spacing	mcon	mcon	190
layer	met1	4	3
rule	met1.WIDTH	min_width	met1	140
rule	met1.SPACE	min_spacing	met1	met1	140
layer	via	5	4
rule	via.WIDTH	min_width	via	150
rule	via.SPACE	min_spacing	via	via	170
layer	met2	6	5
rule	met2.WIDTH	min_width	met2	140
rule	met2.SPACE	min_spacing	met2	met2	140
layer	via2	7	6
rule	via2.WIDTH	min_width	via2	200
rule	via2.SPACE	min_spacing	via2	via2	200
layer	met3	8	7
rule	met3.WIDTH	min_width	met3	300
rule	met3.SPACE	min_spacing	met3	met3	300
layer	via3	9	8
rule	via3.WIDTH	min_width	via3	200
rule	via3.SPACE	min_spacing	via3	via3	200
layer	met4	10	9
rule	met4.WIDTH	min_width	met4	300
rule	met4.SPACE	min_spacing	met4	met4	300
layer	via4	11	10
rule	via4.WIDTH	min_width	via4	800
rule	via4.SPACE	min_spacing	via4	via4	800
layer	met5	12	11
rule	met5.WIDTH	min_width	met5	1600
rule	met5.SPACE	min_spacing	met5	met5	1600
rule	mcon.ENC_met1	enclosure	met1	mcon	30
rule	via.ENC_met1	enclosure	met1	via	55
rule	via.ENC_met2	enclosure	met2	via	55
rule	via2.ENC_met2	enclosure	met2	via2	40
rule	via2.ENC_met3	enclosure	met3	via2	65
rule	via3.ENC_met3	enclosure	met3	via3	60
rule	via3.ENC_met4	enclosure	met4	via3	65
rule	via4.ENC_met4	enclosure	met4	via4	190
rule	via4.ENC_met5	enclosure	met5	via4	310
```

Harness section 6 of `exercise.sh` (full run, exit 0 end to end;
sections 1–4 unchanged, section 5's expected summary updated to the
new deck): the merged export now retains 25 `VIARULE` blocks (stored
merged LEF 1,697,557 bytes, +4,716 vs T1's 1,692,841; exported
`RECT`=34,706 = T1's 34,681 + the 25 viarule cut rects). Section 5's
`t2probe` now reports `checkedRules=31, violationCount=3`
(`met1.SPACE`, `mcon.WIDTH`, plus `mcon.ENC_met1` — the lone mcon
rect is enclosed by no met1 rect). Section 6's `s3probe` (two via
clusters: A with a 40-DBU left margin inside met1 and 240 inside
met2; B at exactly 55 DBU inside both metals):

```text
{"layout":"s3probe","checkedRules":31,"checkedShapes":6,"violationCount":1,"byRule":{"via.ENC_met1":1},…}
  via.ENC_met1  "enclosure: via is not inside met1 by 55 DBU on all sides"
```

Exactly one violation: the under-enclosed (40 < 55, x-axis) cluster-A
via flags `via.ENC_met1`; the at-minimum (exactly 55) cluster-B via
and every `via.ENC_met2` margin pass.

Gates (targeted project+CLI only; workspace tests were not run):
`cargo test -p icstudio-project --test lef_viarule_enclosure` — 13
new synthetic tests pass (parse model + no census entry, writer
round-trip/canonical order, interleaved-group canonicalization,
exact 2-variant deck with 55-DBU minima, no-VIARULE byte-identical
deck, CUT spacing envelope/scalar/table precedence, CUT adjacency
generation + stack-end/zero + CUT-neighbour skips, enclosure-only
participant layer line, 11 named refusals, `merge_tech` carriage +
duplicate refusal, writer hand-built refusals);
`--test lef_drc_generation` 11 pass (incl. the T2 CUT-enclosure
golden, unchanged by the adjacency tier for that shape);
`--lib` 260 pass; `cargo test -p icstudio-cli drc` 8 pass (the
attached fixture has no VIARULE/CUT-enclosure data, so its deck and
explicit-deck parity are byte-identical);
`cargo clippy -p icstudio-project -p icstudio-cli --all-targets`
clean; `rustfmt --edition 2024` clean on `lefdef.rs` and the new test
file. One known-red suite remains outside this slice's scoped files:
`cargo test -p icstudio-project` fails only
`tests/lef_tech_widening.rs` (13 pass / 3 fail —
`tech_shaped_file_parses_with_census_in_order`,
`tech_file_write_round_trip_drops_skipped_and_keeps_retained`,
`skipped_top_level_blocks_require_matching_end`), whose S0
expectations that `VIARULE` is censused and dropped by the writer are
superseded by this slice; the mechanical fix is removing `"VIARULE"`
from its expected census and its writer-gone list and from the
aliased-terminator census assertion (the unterminated/mismatched-END
assertions in that test still pass unchanged). Every other project
test binary passes (lib 260; collaboration 4; formats_oracle 1;
lef_macro_widening 11; lef_pin_model 10; oracle 5).
