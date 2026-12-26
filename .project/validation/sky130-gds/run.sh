#!/bin/sh
# Imports every sky130_fd_sc_hd cell, exports it, and compares the export with
# the original using compare.py. The PDK is fetched, not vendored (Apache-2.0).
# Usage: run.sh PATH_TO_ICSTUDIO_CLI [WORK_DIRECTORY]
set -eu
CLI=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
HERE=$(cd "$(dirname "$0")" && pwd)
WORK=${2:-$(mktemp -d)}
REPO=https://github.com/google/skywater-pdk-libs-sky130_fd_sc_hd
COMMIT=ac7fb61f06e6470b94e8afdf7c25268f62fbd7b1
if [ ! -d "$WORK/pdk/.git" ]; then
    git init -q "$WORK/pdk"
    git -C "$WORK/pdk" fetch -q --depth 1 "$REPO" "$COMMIT"
    git -C "$WORK/pdk" checkout -q FETCH_HEAD
fi
# A reused directory must hold exactly the pinned corpus.
[ "$(git -C "$WORK/pdk" rev-parse HEAD)" = "$COMMIT" ] &&
    [ -z "$(git -C "$WORK/pdk" status --porcelain -- cells)" ] || {
    echo "$WORK/pdk is not a clean checkout of $COMMIT" >&2
    exit 1
}
rm -rf "$WORK/project"
"$CLI" project create --path "$WORK/project" --name sky130 >/dev/null
ok=0
bad=0
# Tracked files only: a reused checkout may also hold ignored ones.
git -C "$WORK/pdk" ls-files -- 'cells/*.gds' >"$WORK/cells.tracked"
sort "$WORK/cells.tracked" >"$WORK/cells.list"
while IFS= read -r cell_path; do
    source="$WORK/pdk/$cell_path"
    name=$(basename "$source" .gds)
    rm -f "$WORK/out.gds"
    if "$CLI" layout import --path "$WORK/project" --name "$name" --input "$source" --format gds >/dev/null &&
        "$CLI" layout export --path "$WORK/project" --name "$name" --output "$WORK/out.gds" --format gds >/dev/null &&
        python3 -I "$HERE/compare.py" "$source" "$WORK/out.gds" >/dev/null; then
        ok=$((ok + 1))
    else
        bad=$((bad + 1))
        echo "FAIL $name"
    fi
done <"$WORK/cells.list"
echo "identical=$ok failed=$bad"
[ "$bad" -eq 0 ] && [ "$ok" -gt 0 ]
