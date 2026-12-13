#!/usr/bin/env bash
# Real Sky130 macro-LEF attach/canonicalize exercise for the bounded LEF
# parser widening (default-form macro FOREIGN).
#
# Provenance: Sky130 (Apache-2.0) under the external PDK root
# ~/.ciel/ciel/sky130/versions/354ca965b3ea7bc881dc849e27f00d1e1d7a2376/sky130A
# Nothing from that tree is copied into this repository. All scratch files
# (including the PIN-stripped wrapper inputs described below) are created
# in a temporary directory and deleted on exit.
#
# What this measures, in order:
#   1. The ORIGINAL macro LEFs through `technology import` (parse + store).
#      Expected today: named refusal at PIN (FOREIGN is widened; PIN,
#      POLYGON-in-OBS and the undeclared-layer references of a macro-only
#      LEF are not — see README.md census).
#   2. A clearly-labelled scratch wrapper per file (PIN blocks removed;
#      for fd_pr also POLYGON lines removed; synthetic ROUTING LAYER
#      declarations prepended for the layers its OBS references) through
#      the full flow: import -> list/show -> attach -> canonicalize ->
#      export. The wrapper exists only to exercise attach/canonicalize
#      mechanics; its numbers are NOT a claim that the originals attach.
set -u

export PATH="/opt/homebrew/bin:$PATH"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
CLI="$REPO_ROOT/rust/target/debug/icstudio-cli"

SKY130_ROOT="${SKY130_ROOT:-$HOME/.ciel/ciel/sky130/versions/354ca965b3ea7bc881dc849e27f00d1e1d7a2376/sky130A}"
FD_SC_HD="$SKY130_ROOT/libs.ref/sky130_fd_sc_hd/lef/sky130_fd_sc_hd.lef"
FD_PR="$SKY130_ROOT/libs.ref/sky130_fd_pr/lef/sky130_fd_pr.lef"

for f in "$FD_SC_HD" "$FD_PR"; do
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
  echo "  POLYGON lines:      $(grep -cE '^[[:space:]]*POLYGON[[:space:]]' "$f")"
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

echo "== 2. scratch wrappers (PIN stripped; fd_pr also POLYGON stripped; synthetic layer decls) =="
python3 - "$FD_SC_HD" "$SCRATCH/fd_sc_hd_wrapper.lef" <<'PY'
import re, sys
src, dst = sys.argv[1], sys.argv[2]
out, skip, depth = [], False, 0
for line in open(src):
    s = line.strip()
    if not skip:
        if re.match(r'PIN\b', s):
            skip, depth = True, 1
            continue
        out.append(line)
    else:
        if re.match(r'PORT\b', s):
            depth += 1
        elif s == 'END' and depth > 1:
            depth -= 1
        elif re.match(r'END\s+\S+', s) and depth == 1:
            skip = False
text = ''.join(out)
layers = sorted(set(re.findall(r'^\s*LAYER\s+(\S+)\s*;', text, re.M)))
header = ''.join(f"LAYER {name}\n  TYPE ROUTING ;\nEND {name}\n" for name in layers)
open(dst, 'w').write(header + text)
print(f"wrapper layers prepended ({len(layers)}): {layers}")
PY
python3 - "$FD_PR" "$SCRATCH/fd_pr_wrapper.lef" <<'PY'
import re, sys
src, dst = sys.argv[1], sys.argv[2]
out, skip, depth = [], False, 0
for line in open(src):
    s = line.strip()
    if not skip:
        if re.match(r'PIN\b', s):
            skip, depth = True, 1
            continue
        if re.match(r'POLYGON\b', s):
            continue
        out.append(line)
    else:
        if re.match(r'PORT\b', s):
            depth += 1
        elif s == 'END' and depth > 1:
            depth -= 1
        elif re.match(r'END\s+\S+', s) and depth == 1:
            skip = False
text = ''.join(out)
layers = sorted(set(re.findall(r'^\s*LAYER\s+(\S+)\s*;', text, re.M)))
header = ''.join(f"LAYER {name}\n  TYPE ROUTING ;\nEND {name}\n" for name in layers)
open(dst, 'w').write(header + text)
print(f"wrapper layers prepended ({len(layers)}): {layers}")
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

echo "== stored + canonical sizes =="
find "$PROJECT/.icstudio/technology" -type f -exec wc -c {} + | sort
echo "FOREIGN count in each exported canonical LEF (skipped statements are dropped; expect 0):"
grep -c "FOREIGN" "$SCRATCH"/sky130-*_exported.lef || true

echo "== done (scratch removed on exit) =="
