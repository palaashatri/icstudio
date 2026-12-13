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

echo "== stored + canonical sizes =="
find "$PROJECT/.icstudio/technology" -type f -exec wc -c {} + | sort
echo "FOREIGN count in each exported canonical LEF (skipped statements are dropped; expect 0):"
grep -c "FOREIGN" "$SCRATCH"/sky130-*_exported.lef || true
echo "PIN/POLYGON/ANTENNA/RECT counts in each exported canonical LEF (must match the originals printed at the top):"
for f in "$SCRATCH"/sky130-*_exported.lef; do
  echo "$f PIN=$(grep -cE '^[[:space:]]*PIN[[:space:]]' "$f") POLYGON=$(grep -cE '^[[:space:]]*POLYGON[[:space:]]' "$f") ANTENNA=$(grep -cE '^[[:space:]]*ANTENNA' "$f") RECT=$(grep -cE '^[[:space:]]*RECT[[:space:]]' "$f")"
done

echo "== done (scratch removed on exit) =="
