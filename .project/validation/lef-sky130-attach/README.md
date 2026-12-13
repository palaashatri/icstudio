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
