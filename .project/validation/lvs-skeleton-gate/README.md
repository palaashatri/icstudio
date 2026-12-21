# LVS skeleton gate — real sky130 `inv_1` vs `--rules-from-cifintech`

Gate experiment for Slice A: the skeleton-deck generator in
`rust/icstudio-lvs/src/deck.rs` (`lvs_deck_text_from_calma`) and the
CLI flag `lvs run --rules-from-cifintech FILE`
(`rust/icstudio-cli/src/lib.rs`), exercised against the **real**
sky130A cifintech file and the real `sky130_fd_sc_hd__inv_1` cell.
Fixture bytes are generated at run time into a temp directory by
[`make_inv1_fixture.py`](make_inv1_fixture.py); nothing GDS/PDK is
vendored in this repository. This README records only numbers copied
from actual runs.

## Reproduce

```bash
# build the CLI first (from rust/)
cargo build -p icstudio-cli

# generate fixtures and run the whole gate (uses the klayout.db venv)
~/.local/share/icstudio-tools/venv/bin/python \
  .project/validation/lvs-skeleton-gate/make_inv1_fixture.py --run
```

Optional overrides: `--gds`, `--cdl`, `--cifintech`, `--outdir`,
`--cli`. Without `--run` the script only generates fixtures and
prints a JSON report. Manual equivalent per CDL variant:
`project create`, `layout import --format gds` (stripped GDS),
`schematic import --format cdl` (extracted inv_1 CDL), then
`lvs run --rules-from-cifintech <real sky130A-cifin.tech>`.

Sources found on this machine for the recorded run (user-local,
not committed): `~/.ciel/ciel/sky130/versions/354ca965…/sky130A/…`
`libs.tech/magic/sky130A-cifin.tech`,
`libs.ref/sky130_fd_sc_hd/gds/sky130_fd_sc_hd.gds`,
`libs.ref/sky130_fd_sc_hd/cdl/sky130_fd_sc_hd.cdl` (inv_1 block at
CDL lines 9693–9699: `MMIN1 … nfet_01v8 … w=0.65 l=0.15`,
`MMIP1 … pfet_01v8_hvt … w=1.0 l=0.15`).

## Fixture generation (recorded numbers)

- Stripped GDS: cell `sky130_fd_sc_hd__inv_1` copied as the sole top
  cell, all other cells deleted, all text shapes erased:
  **54 shapes before strip, 8 text shapes erased** (texts were
  `Y`×2, `A`, `VGND`, `VPWR`, `VNB`, `VPB`, and the `inv_1` cell
  label), **46 shapes stored** on layout import, DBU 0.001 µm.
  Shapes on the skeleton-bound pairs in the cell:
  DIFF 65/20 ×2, POLY 66/20 ×1, CONT 66/44 ×11, LI 67/20 ×6,
  MCON 67/44 ×6, MET1 68/20 ×2 (plus unbound layers such as
  NWELL 64/20, PSDM 94/20, NSDM 93/44, …).
- CDL fixture translations (runtime only, documented in the script):
  foundry `.SUBCKT`/`.ENDS` → bounded-subset `*.SUBCKT`/`*.ENDS`,
  and the `*.PININFO` comment directive is dropped (the bounded CDL
  reader rejects both forms verbatim). Two variants are then run:
  - `verbatim`: w/l bare numbers kept (`w=0.65 l=0.15`, `w=1.0 l=0.15`).
  - `units`: bare w=/l= numbers gain an explicit `u` suffix
    (`w=0.65u`, …). Sky130 CDL dimension values are implicit
    micrometres; this project's SPICE SI parser reads a bare number
    as metres (`parse_si`). Values are unchanged; only the unit is
    made explicit. Both variants are reported so the units
    convention is never mistaken for a topology/axis verdict.

## Generated deck from the real cifintech (exact text)

First-occurrence order; `<TAB>` is a literal tab. 15 bindings.
Note `RDL` appears twice in the real file (`74/20`, then `10/0`
under a second style section); first occurrence wins.

```text
ICSTUDIO_LVS<TAB>1
diff<TAB>DIFF<TAB>65<TAB>20
gate<TAB>POLY<TAB>66<TAB>20
contact<TAB>CONT<TAB>66<TAB>44
conductor<TAB>LI<TAB>67<TAB>20
contact<TAB>MCON<TAB>67<TAB>44
conductor<TAB>MET1<TAB>68<TAB>20
contact<TAB>VIA1<TAB>68<TAB>44
conductor<TAB>MET2<TAB>69<TAB>20
contact<TAB>VIA2<TAB>69<TAB>44
conductor<TAB>MET3<TAB>70<TAB>20
contact<TAB>VIA3<TAB>70<TAB>44
conductor<TAB>MET4<TAB>71<TAB>20
contact<TAB>VIA4<TAB>71<TAB>44
conductor<TAB>MET5<TAB>72<TAB>20
conductor<TAB>RDL<TAB>74<TAB>20
```

## Gate results (verbatim from actual runs)

All 8 CLI steps (project create / layout import / schematic import /
lvs run, ×2 variants) exited 0. The `lvs run` summaries:

### Variant `verbatim` (bare w/l numbers)

```json
{"layout":"inv_1","schematic":"sky130_fd_sc_hd__inv_1","matched":false,"extractedDevices":2,"matchedDevices":0,"mismatchCount":10,"mismatches":[{"kind":"net_mismatch","detail":"netlist port 'A' has no corresponding extracted net","extracted":null,"expected":"{\"port\":\"A\"}"},{"kind":"net_mismatch","detail":"netlist port 'VGND' has no corresponding extracted net","extracted":null,"expected":"{\"port\":\"VGND\"}"},{"kind":"net_mismatch","detail":"netlist port 'VNB' has no corresponding extracted net","extracted":null,"expected":"{\"port\":\"VNB\"}"},{"kind":"net_mismatch","detail":"netlist port 'VPB' has no corresponding extracted net","extracted":null,"expected":"{\"port\":\"VPB\"}"},{"kind":"net_mismatch","detail":"netlist port 'VPWR' has no corresponding extracted net","extracted":null,"expected":"{\"port\":\"VPWR\"}"},{"kind":"net_mismatch","detail":"netlist port 'Y' has no corresponding extracted net","extracted":null,"expected":"{\"port\":\"Y\"}"},{"kind":"extra_device","detail":"extracted device 'M0' has no netlist counterpart","extracted":"{\"id\":\"M0\",\"kind\":\"mosfet\",\"model\":null,\"w\":650,\"l\":150,\"value\":null,\"terminals\":{\"drain\":\"N$2\",\"gate\":\"N$0\",\"source\":\"N$3\"}}","expected":null},{"kind":"extra_device","detail":"extracted device 'M1' has no netlist counterpart","extracted":"{\"id\":\"M1\",\"kind\":\"mosfet\",\"model\":null,\"w\":1000,\"l\":150,\"value\":null,\"terminals\":{\"drain\":\"N$1\",\"gate\":\"N$0\",\"source\":\"N$3\"}}","expected":null},{"kind":"missing_device","detail":"netlist device 'M_MMIN1' has no extracted counterpart","extracted":null,"expected":"{\"name\":\"M_MMIN1\",\"kind\":\"mosfet\",\"model\":\"nfet_01v8\",\"w\":0.65,\"l\":0.15,\"value\":null,\"terminals\":[\"Y\",\"A\",\"VGND\",\"VNB\"]}"},{"kind":"missing_device","detail":"netlist device 'M_MMIP1' has no extracted counterpart","extracted":null,"expected":"{\"name\":\"M_MMIP1\",\"kind\":\"mosfet\",\"model\":\"pfet_01v8_hvt\",\"w\":1,\"l\":0.15,\"value\":null,\"terminals\":[\"Y\",\"A\",\"VPWR\",\"VPB\"]}"}]}
```

### Variant `units` (explicit `u` suffix on w/l)

```json
{"layout":"inv_1","schematic":"sky130_fd_sc_hd__inv_1","matched":false,"extractedDevices":2,"matchedDevices":2,"mismatchCount":5,"mismatches":[{"kind":"net_mismatch","detail":"extracted nets 'N$2' and 'N$1' both correspond to netlist net 'Y'","extracted":"{\"net\":\"N$2\"}","expected":"{\"net\":\"Y\"}"},{"kind":"net_mismatch","detail":"extracted net 'N$3' is assigned to 'VGND' (1 votes) but also votes for unclaimed netlist net(s) 'VPWR' (1 votes) (possible short)","extracted":"{\"net\":\"N$3\"}","expected":"{\"nets\":[\"VPWR\"]}"},{"kind":"net_mismatch","detail":"netlist port 'VNB' has no corresponding extracted net","extracted":null,"expected":"{\"port\":\"VNB\"}"},{"kind":"net_mismatch","detail":"netlist port 'VPB' has no corresponding extracted net","extracted":null,"expected":"{\"port\":\"VPB\"}"},{"kind":"net_mismatch","detail":"netlist port 'VPWR' has no corresponding extracted net","extracted":null,"expected":"{\"port\":\"VPWR\"}"}]}
```

Persisted full report (`units`, `--persist`): `matchedDevices: 2`,
`netCorrespondence: {"N$0":"A","N$1":"Y","N$3":"VGND"}`,
`deviceCorrespondence: {"M0":"M_MMIN1","M1":"M_MMIP1"}`.

## Analysis / findings (no matcher or deck hack applied)

- **Extraction works on the real cell.** Two MOSFETs are recognised
  from the single POLY shape over the two DIFF rects:
  `M0 w=650 l=150` (DBU), `M1 w=1000 l=150` (DBU), terminals
  `M0 {drain N$2, gate N$0, source N$3}`,
  `M1 {drain N$1, gate N$0, source N$3}`.
- **W/L axis verdict: CORRECT, no swap.** 650/150 DBU = 0.65/0.15 µm
  and 1000/150 DBU = 1.0/0.15 µm match the CDL `w`/`l` under the
  extractor's existing convention (rectangular/polygon channel:
  `W` = wide-axis extent, `L` = min extent resp. area/`W`). In the
  `units` variant both devices pair (`matchedDevices: 2`) with
  **zero** `parameter_mismatch` entries.
- **`verbatim` failure is a units-convention finding, not a deck or
  axis failure.** Expected w parses as 0.65 m / 1.0 m (bare SI
  number) against extracted 6.5e-7 m / 1.0e-6 m — a 1e6 factor from
  sky130 CDL's implicit-micrometre convention. Pairing collapses to
  `extra_device`/`missing_device` + all six ports uncorresponded
  (`netCorrespondence: {}`), instead of a named parameter mismatch.
- **`units` remaining failure is net correspondence, 5×
  `net_mismatch`, in two groups:**
  1. Drain-side convention (mismatches 1, 2, 5). The extractor
     reports the lower-coordinate (low-x) diffusion piece as
     `drain` and the higher as `source` (crate convention). In this
     cell both transistors' real drains are the high-x pieces
     (output LI contacts the x800–970 CONTs on both DIFF rects; the
     low-x pieces go via LI to the rails), so extracted `source`
     net `N$3` is the common real drain `Y`, and extracted drains
     `N$2`/`N$1` are the real sources `VGND`/`VPWR`. A consistent
     swapped correspondence exists and device pairing finds it
     (`M0↔M_MMIN1`, `M1↔M_MMIP1`), but net-correspondence voting
     assigns `N$1→Y`, `N$3→VGND` and reports the conflicts above.
     Pre-existing matcher behaviour, outside this slice's scope;
     not hacked.
  2. Bulk-only ports (mismatches 3, 4: `VNB`, `VPB`). Bulk is not
     extracted and the skeleton binds no TAP/NWELL, so these ports
     have no extracted net. They are unconstrained for device
     pairing, yet port correspondence still flags them.
- **Recusals exercised by this gate:** derived types
  (ndiff/pdiff/taps) unsupported — no such binding is emitted;
  polarity, bulk and model names unchecked (extracted `model:
  null`; pairing was by kind, W/L and topology); labels absent
  (TEXT stripped, skeleton binds no label layer — the gate net
  `N$0↔A` correspondence came from topology, not a label).

## Verdict

`matched: false` in both variants. The skeleton generator itself
works on the real file (15 bindings, real-file `RDL` redefinition
handled first-occurrence-wins, generated deck runs through the
normal compile/run/persist path). Extraction, device recognition
and the W/L axis are correct on the real cell. The remaining
mismatches are (a) the bare-number units convention of foundry CDL
vs this project's SI parser, and (b) pre-existing matcher net
correspondence behaviour for flipped drain sides and bulk-only
ports — both reported here as findings, neither hacked in this
slice.
