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
