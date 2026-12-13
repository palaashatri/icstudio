# LEF macro widening — Sky130 attach/canonicalize exercise

Validation harness for the bounded LEF parser widening in
`rust/icstudio-project/src/lefdef.rs` (default-form macro `FOREIGN`).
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
(`LefMacro` keeps `class`/`size`/`origin`/`site`/`obs`; `to_layout` scales
`OBS` rects exactly as written).

## Dispositions

| Kind | Disposition | Justification |
|---|---|---|
| `FOREIGN` name-only / `(0 0)` / `N` | **widened**: accepted, skipped, censused in `LefLibrary::skipped` | Default offset/orientation; foreign-cell name is never resolved by this subset; cannot change parsed OBS geometry/connectivity. Dropped by `write_lef` (documented transform loss). |
| `FOREIGN` non-zero pt or non-`N` orient | named refusal | That is the macro↔foreign-cell placement correspondence — geometry-affecting for any foreign-cell consumer; not modelled, never silently dropped. |
| `PIN` (+`PORT`/`DIRECTION`/`USE`/`SHAPE`/`ANTENNA*`) | named refusal (at `PIN`) | Pin port rects are connectivity geometry; `LefMacro` has no pin model, so skipping would lose connectivity. |
| `POLYGON` in `OBS`/`PORT` | named refusal | Polygon geometry; model stores rects only. |
| `SYMMETRY` | already skipped (pre-existing); now censused | Placement-flip constraint, not extracted geometry. |
| `EEQ`/`LEQ` (absent here) | named refusal (unchanged) | Electrical-equivalence/pin-correspondence semantics; unmodelled. |
| top-level `SITE`, `PROPERTY`, unknown statements | named refusal (unchanged) | Site geometry / arbitrary properties can carry geometry rules. |
| undeclared OBS layers (file shape, not a statement) | error: `unknown layer '…' in OBS of MACRO '…'` | Macro-only LEFs declare no layers; a technology attach needs layer declarations (tech LEF or synthetic wrapper). |

API decision: `LefLibrary` gained `pub skipped: Vec<String>` (one
uppercased kind per skipped occurrence, file order). A repo-wide grep
found no `LefLibrary { … }` literal outside `lefdef.rs` (parser init plus
two in-file test literals, updated), so no in-repo caller breaks. The
census is excluded from `PartialEq`: `write_lef` never emits skipped
statements, so a canonical re-parse has an empty census and must still
compare equal to the original model.

## Real exercise (measured outputs)

Original files through `technology import` (post-widening CLI):

```text
icstudio: invalid lef library '…/sky130_fd_sc_hd.lef': line 12: unsupported LEF statement 'PIN' in MACRO 'sky130_fd_sc_hd__a2bb2o_1'   [exit 1]
icstudio: invalid lef library '…/sky130_fd_pr.lef': line 26: unsupported LEF statement 'PIN' in MACRO 'sky130_fd_pr__cap_vpp_02p4x04p6_m1m2_noshield'   [exit 1]
{"technologies":[]}
```

i.e. the `FOREIGN` refusal is gone (line 7/23 → next refusal is `PIN`),
but the originals still do **not** attach: `PIN` modelling is the next
slice, and behind it `POLYGON`-in-`OBS` (fd_pr) and the missing layer
declarations of a macro-only file.

To exercise attach/canonicalize mechanics, the script builds a labelled
scratch wrapper per file in its temp dir (PIN blocks removed; fd_pr also
`POLYGON` lines removed; synthetic `TYPE ROUTING` declarations prepended
for the 12 layers each wrapper's OBS references). Wrapper results:

```text
fd_sc_hd wrapper (1,187,647 bytes in):
  import       {"name":"sky130-fdsc","layers":12,"vias":0,"macros":437,"dbuPerMicron":1000}
  canonicalize {"name":"sky130-fdsc",…,"layers":12,"forced":false}   → sky130-fdsc.ictech (324 bytes)
  export       bytes=1017592, layers=12, vias=0, macros=437; FOREIGN count in export: 0
  attach       {"attached":"sky130-fdsc","exists":true}
fd_pr wrapper (4,859,461 bytes in):
  import       {"name":"sky130-fdpr","layers":12,"vias":0,"macros":288,"dbuPerMicron":1000}
  canonicalize {"name":"sky130-fdpr",…,"layers":12,"forced":false}   → sky130-fdpr.ictech (323 bytes)
  export       bytes=3169687, layers=12, vias=0, macros=288; FOREIGN count in export: 0
  attach       {"attached":"sky130-fdpr","exists":true}
stored: sky130-fdsc.lef 1,017,592 B · sky130-fdpr.lef 3,169,687 B · .rev sidecars 1 B each
```

Skipped-by-kind for the wrappers (structural count of the inputs the
parser consumed: the CLI summary JSON does not surface the census, so
these are grep counts of the exact statements skipped — `FOREIGN` ×437 /
×288 and `SYMMETRY` ×437 (fd_sc_hd), `NOWIREEXTENSIONATPIN` ×1 each).
Pins parsed: 0 by construction (the model has no pin field; in the
originals there are 3,526 / 974 `PIN` blocks, all behind the refusal).

The numbers above are from a final full run in which the script rebuilt
`icstudio-cli` from source (`cargo build -p icstudio-cli`, exit 0) and
ran end-to-end (exit 0). `SKIP_BUILD=1` exists only to reuse an existing
binary; it was not needed for the recorded numbers.
