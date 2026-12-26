#!/bin/sh
# Runs sky130-subset.drc over every sky130_fd_sc_hd cell and tallies the
# results. Needs the project created by ../sky130-gds/run.sh.
# Usage: run.sh PATH_TO_ICSTUDIO_CLI SKY130_GDS_WORK_DIRECTORY
set -eu
CLI=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
HERE=$(cd "$(dirname "$0")" && pwd)
WORK=$2
# Tracked files only: a reused checkout may also hold ignored ones.
git -C "$WORK/pdk" ls-files -- 'cells/*.gds' >"$WORK/cells.tracked"
sort "$WORK/cells.tracked" >"$WORK/cells.list"
while IFS= read -r cell_path; do
    source="$WORK/pdk/$cell_path"
    "$CLI" drc run --path "$WORK/project" --layout "$(basename "$source" .gds)" --rules "$HERE/sky130-subset.drc"
    echo
done <"$WORK/cells.list" >"$WORK/drc.out"
python3 -I "$HERE/tally.py" <"$WORK/drc.out"
