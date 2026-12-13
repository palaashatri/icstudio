#!/usr/bin/env bash
# Real Sky130 macro-LEF attach/canonicalize exercise for the bounded LEF
# parser widening (default-form macro FOREIGN; PIN/PORT/POLYGON/ANTENNA*).
#
# Provenance: Sky130 (Apache-2.0) under the external PDK root
# ~/.ciel/ciel/sky130/versions/354ca965b3ea7bc881dc849e27f00d1e1d7a2376/sky130A
# Nothing from that tree is copied into this repository. All scratch files
# (including the layer-decl-prepended wrapper inputs described below) are
# created in a temporary directory and deleted on exit.
#
# What this measures, in order:
#   1. The ORIGINAL macro LEFs through `technology import` (parse + store).
#      Expected today: the whole file parses (PIN/POLYGON retained) and the
#      import is refused only by the named undeclared-layer check — the
#      macro-only LEFs declare no layers and the ciel tree carries no tech
#      LEF (24 *.lef files, all macro LEFs; content-searched for
#      'LAYER <name>'/'TYPE ROUTING', none). See README.md census.
#   2. A clearly-labelled scratch wrapper per file (synthetic ROUTING LAYER
#      declarations prepended for every layer its OBS/PIN PORTs reference;
#      nothing stripped — `technology import` is one file per technology,
#      so the declarations must live in the same file) through the full
#      flow: import -> canonicalize -> export -> attach. The wrapper exists
#      only to supply the missing declarations; its numbers are NOT a claim
#      that a real tech LEF attaches, but PIN/POLYGON/ANTENNA/RECT counts in
#      the export must match the originals exactly (printed below).
#   3. T1: the ORIGINAL fd_sc_hd macro LEF merged tech-seeded with the real
#      hd __nom.tlef via `technology import --tech-input` (no wrapper):
#      merged import -> canonicalize -> export -> single-file re-import of
#      the export (equal counts) -> revision-checked merged update ->
#      attach. Expected merged counts: layers=14, vias=25, macros=437.
#   5. T2: CLI `drc run --rules-from-attached` against the section-4 merged
#      sky130-merged technology on a scratch layout (`layout create` +
#      `layout patch` add_rectangle flow): three met1 rects (gaps 139 and
#      140 DBU) plus one small mcon CUT rect. Expected: checkedRules=22
#      (11 emitting layers x WIDTH+SPACE; 10 of the rules are CUT), with
#      exactly the met1.SPACE (139 < 140 base cell) and mcon.WIDTH
#      (100 < 170) violations -- proving the generated deck's CUT rules
#      and the met1 spacing-table base cell (140 DBU) flow through the
#      unchanged CLI compile/run path. No CLI surface prints the
#      generated deck text itself; the deck lines are recorded in
#      README.md (T2 section).
#   6. S3: the same merged deck now carries 9 enclosure rules (31 rules
#      total; the (li1, mcon) pair collapses to 0 and emits nothing) from
#      the 25 retained VIARULE ... GENERATE blocks. A scratch `s3probe`
#      layout carries two via clusters: cluster A has its via only
#      40 DBU inside its met1 rect (< 55 required by via.ENC_met1) while
#      comfortably inside its met2 rect, and cluster B sits at exactly
#      55 DBU inside both. Expected: checkedRules=31, checkedShapes=6,
#      exactly one violation (via.ENC_met1) -- the under-enclosed via
#      flags on the x axis and the at-minimum via passes.
set -u

export PATH="/opt/homebrew/bin:$PATH"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
CLI="$REPO_ROOT/rust/target/debug/icstudio-cli"

SKY130_ROOT="${SKY130_ROOT:-$HOME/.ciel/ciel/sky130/versions/354ca965b3ea7bc881dc849e27f00d1e1d7a2376/sky130A}"
FD_SC_HD="$SKY130_ROOT/libs.ref/sky130_fd_sc_hd/lef/sky130_fd_sc_hd.lef"
FD_PR="$SKY130_ROOT/libs.ref/sky130_fd_pr/lef/sky130_fd_pr.lef"
HD_TLEF="$SKY130_ROOT/libs.ref/sky130_fd_sc_hd/techlef/sky130_fd_sc_hd__nom.tlef"

for f in "$FD_SC_HD" "$FD_PR" "$HD_TLEF"; do
  if [ ! -f "$f" ]; then
    echo "MISSING external PDK file: $f" >&2
    echo "Set SKY130_ROOT to the extracted sky130A tree (never vendor it)." >&2
    exit 2
  fi
done

echo "== provenance (external root only; nothing vendored) =="
for f in "$FD_SC_HD" "$FD_PR"; do
  echo "$f"
  wc -c "$f"
  shasum -a 256 "$f"
  echo "  FOREIGN statements: $(grep -cE '^[[:space:]]*FOREIGN[[:space:]]' "$f")"
  echo "  PIN blocks:         $(grep -cE '^[[:space:]]*PIN[[:space:]]' "$f")"
  echo "  ANTENNA lines:      $(grep -cE '^[[:space:]]*ANTENNA' "$f")"
  echo "  POLYGON lines:      $(grep -cE '^[[:space:]]*POLYGON[[:space:]]' "$f")"
  echo "  RECT lines:         $(grep -cE '^[[:space:]]*RECT[[:space:]]' "$f")"
  echo "  SYMMETRY lines:     $(grep -cE '^[[:space:]]*SYMMETRY[[:space:]]' "$f")"
done

echo "== build CLI =="
if [ "${SKIP_BUILD:-0}" = "1" ] && [ -x "$CLI" ]; then
  echo "SKIP_BUILD=1: using existing $CLI (must already include the lefdef change)"
else
  (cd "$REPO_ROOT/rust" && cargo build -q -p icstudio-cli) || exit 2
fi
[ -x "$CLI" ] || { echo "CLI binary not found at $CLI" >&2; exit 2; }

SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/lef-sky130-attach.XXXXXX")"
trap 'rm -rf "$SCRATCH"' EXIT
PROJECT="$SCRATCH/project"
mkdir -p "$PROJECT"
echo "== scratch project: $PROJECT (deleted on exit) =="

run() { echo "+ $*"; "$@"; echo "  [exit $?]"; }

echo "== 1. original macro LEFs: technology import (named refusal expected) =="
run "$CLI" technology import --path "$PROJECT" --name sky130-fdsc-orig --input "$FD_SC_HD"
run "$CLI" technology import --path "$PROJECT" --name sky130-fdpr-orig --input "$FD_PR"
run "$CLI" technology list --path "$PROJECT"

echo "== 2. scratch wrappers (synthetic layer decls prepended; nothing stripped) =="
python3 - "$FD_SC_HD" "$SCRATCH/fd_sc_hd_wrapper.lef" "$FD_PR" "$SCRATCH/fd_pr_wrapper.lef" <<'PY'
import re, sys
# Scratch mechanics only: prepend synthetic ROUTING declarations for every
# layer referenced by OBS/PIN PORTs. Nothing is stripped.
for src, dst in [(sys.argv[1], sys.argv[2]), (sys.argv[3], sys.argv[4])]:
    text = open(src).read()
    layers = sorted(set(re.findall(r'^\s*LAYER\s+(\S+)\s*;', text, re.M)))
    header = ''.join(f"LAYER {name}\n  TYPE ROUTING ;\nEND {name}\n" for name in layers)
    open(dst, 'w').write(header + text)
    print(f"{dst}: wrapper layers prepended ({len(layers)}): {layers}")
PY

echo "== 3. wrapper attach flow: import -> canonicalize -> export =="
for spec in "sky130-fdsc:$SCRATCH/fd_sc_hd_wrapper.lef" "sky130-fdpr:$SCRATCH/fd_pr_wrapper.lef"; do
  name="${spec%%:*}"; input="${spec#*:}"
  echo "-- $name (wrapper input $(wc -c < "$input") bytes)"
  run "$CLI" technology import --path "$PROJECT" --name "$name" --input "$input"
  run "$CLI" technology canonicalize --path "$PROJECT" --name "$name"
  run "$CLI" technology export --path "$PROJECT" --name "$name" --output "$SCRATCH/${name}_exported.lef"
  run "$CLI" technology attach --path "$PROJECT" --name "$name"
  run "$CLI" technology attached --path "$PROJECT"
done
run "$CLI" technology list --path "$PROJECT"

echo "== 4. T1 tech-seeded merged import: sky130_fd_sc_hd macro + hd __nom.tlef =="
echo "Tech LEF provenance (read in place; nothing vendored):"
echo "$HD_TLEF"
wc -c "$HD_TLEF"
shasum -a 256 "$HD_TLEF"
echo "  LAYER declarations: $(grep -cE '^LAYER[[:space:]]' "$HD_TLEF")"
echo "  VIA declarations:   $(grep -cE '^VIA[[:space:]]' "$HD_TLEF")"
echo "  macro LEF LAYER declarations (expect 0; merged layers come from the tech file): $(grep -cE '^LAYER[[:space:]]' "$FD_SC_HD" || true)"
# Expected merged counts: layers=14 (tech), vias=25 (tech), macros=437 (macro);
# canonicalize layers=12 (14 - 2 MASTERSLICE).
run "$CLI" technology import --path "$PROJECT" --name sky130-merged --input "$FD_SC_HD" --tech-input "$HD_TLEF"
run "$CLI" technology canonicalize --path "$PROJECT" --name sky130-merged
run "$CLI" technology export --path "$PROJECT" --name sky130-merged --output "$SCRATCH/sky130-merged_exported.lef"
echo "-- re-import the exported (self-contained) LEF as a single file; counts must match:"
run "$CLI" technology import --path "$PROJECT" --name sky130-merged-reimport --input "$SCRATCH/sky130-merged_exported.lef"
echo "-- revision-checked merged update smoke (same inputs, expected-revision 1 -> 2):"
run "$CLI" technology update --path "$PROJECT" --name sky130-merged --input "$FD_SC_HD" --tech-input "$HD_TLEF" --expected-revision 1
run "$CLI" technology attach --path "$PROJECT" --name sky130-merged
run "$CLI" technology attached --path "$PROJECT"
run "$CLI" technology list --path "$PROJECT"

echo "== 5. T2 generated deck via CLI: drc run --rules-from-attached (merged hd tech) =="
# Scratch layout at 1e-9 m/DBU (= 1000 DBU/um), top cell TOP, revision 1.
# Merged-technology included order (deck pairs): li1 (2,1), mcon CUT (3,2),
# met1 (4,3), via CUT (5,4), met2 (6,5), via2 CUT (7,6), met3 (8,7),
# via3 CUT (9,8), met4 (10,9), via4 CUT (11,10), met5 (12,11);
# licon CUT (1,0) declares no WIDTH/SPACING and emits nothing.
run "$CLI" layout create --path "$PROJECT" --name t2probe --top TOP --dbu 1e-9
cat > "$SCRATCH/t2probe_ops.json" <<'JSON'
[{"op":"add_rectangle","cell":"TOP","layer":4,"datatype":3,"x":0,"y":0,"w":1000,"h":1000},
 {"op":"add_rectangle","cell":"TOP","layer":4,"datatype":3,"x":1139,"y":0,"w":1000,"h":1000},
 {"op":"add_rectangle","cell":"TOP","layer":4,"datatype":3,"x":2279,"y":0,"w":1000,"h":1000},
 {"op":"add_rectangle","cell":"TOP","layer":3,"datatype":2,"x":5000,"y":0,"w":100,"h":100}]
JSON
run "$CLI" layout patch --path "$PROJECT" --name t2probe --expected-revision 1 --ops "$SCRATCH/t2probe_ops.json"
echo "-- met1 rects are 1000 DBU wide with edge gaps 139 (0->1139) and 140 (1139->2279):"
echo "   exactly one met1.SPACE violation (139 < 140 base cell; the 140 gap is clean)"
echo "   proves the met1 SPACE threshold is 140 DBU (0.14 um, the table minimum cell)."
echo "-- the 100x100 mcon CUT rect violates mcon.WIDTH (170), proving CUT rules compile+run."
echo "-- S3 update: the deck now also carries 9 enclosure rules (31 total), and the lone"
echo "   mcon rect is enclosed by no met1 rect, so mcon.ENC_met1 (30 DBU) also flags."
echo "-- expected summary: checkedRules=31, violationCount=3 (met1.SPACE, mcon.WIDTH, mcon.ENC_met1)."
run "$CLI" drc run --path "$PROJECT" --layout t2probe --rules-from-attached

echo "== 6. S3 VIARULE enclosure via CLI: drc run --rules-from-attached (merged hd tech) =="
echo "-- VIARULE blocks retained in the exported merged LEF: $(grep -c '^VIARULE' "$SCRATCH/sky130-merged_exported.lef") (expect 25)"
# Scratch layout `s3probe` at 1000 DBU/um. Deck pairs (section 5 note):
# met1 (4,3), via CUT (5,4), met2 (6,5). Cluster A (y 0..1000): met1
# x 0..1000, met2 x -200..1200 (both h 1000); via x 40..340, y 400..600
# -- left margin 40 inside met1 (< 55, flags via.ENC_met1), 240 inside
# met2 (clean). Cluster B: met1/met2 x 5000..6000, y 0..1000; via
# x 5055..5355, y 400..600 -- left margin exactly 55 inside both (clean).
run "$CLI" layout create --path "$PROJECT" --name s3probe --top TOP --dbu 1e-9
cat > "$SCRATCH/s3probe_ops.json" <<'JSON'
[{"op":"add_rectangle","cell":"TOP","layer":4,"datatype":3,"x":0,"y":0,"w":1000,"h":1000},
 {"op":"add_rectangle","cell":"TOP","layer":6,"datatype":5,"x":-200,"y":0,"w":1400,"h":1000},
 {"op":"add_rectangle","cell":"TOP","layer":5,"datatype":4,"x":40,"y":400,"w":300,"h":200},
 {"op":"add_rectangle","cell":"TOP","layer":4,"datatype":3,"x":5000,"y":0,"w":1000,"h":1000},
 {"op":"add_rectangle","cell":"TOP","layer":6,"datatype":5,"x":5000,"y":0,"w":1000,"h":1000},
 {"op":"add_rectangle","cell":"TOP","layer":5,"datatype":4,"x":5055,"y":400,"w":300,"h":200}]
JSON
run "$CLI" layout patch --path "$PROJECT" --name s3probe --expected-revision 1 --ops "$SCRATCH/s3probe_ops.json"
echo "-- expected: checkedRules=31 (22 width/space + 9 enclosure), checkedShapes=6,"
echo "   exactly one violation: via.ENC_met1 (cluster A via is 40 DBU inside met1 on the"
echo "   left, < 55 required; cluster B via at exactly 55 DBU inside both metals passes,"
echo "   and every via.ENC_met2 margin is >= 55)."
run "$CLI" drc run --path "$PROJECT" --layout s3probe --rules-from-attached

echo "== stored + canonical sizes =="
find "$PROJECT/.icstudio/technology" -type f -exec wc -c {} + | sort
echo "FOREIGN count in each exported canonical LEF (skipped statements are dropped; expect 0):"
grep -c "FOREIGN" "$SCRATCH"/sky130-*_exported.lef || true
echo "PIN/POLYGON/ANTENNA/RECT counts in each exported canonical LEF (must match the originals printed at the top):"
for f in "$SCRATCH"/sky130-*_exported.lef; do
  echo "$f PIN=$(grep -cE '^[[:space:]]*PIN[[:space:]]' "$f") POLYGON=$(grep -cE '^[[:space:]]*POLYGON[[:space:]]' "$f") ANTENNA=$(grep -cE '^[[:space:]]*ANTENNA' "$f") RECT=$(grep -cE '^[[:space:]]*RECT[[:space:]]' "$f")"
done

echo "== done (scratch removed on exit) =="
