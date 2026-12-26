#!/bin/sh
# Compares every sky130_fd_sc_hd cell layout with its foundry CDL netlist.
# Needs the project created by ../sky130-gds/run.sh. CDL dimensions are in
# micrometres, hence --netlist-scale 1e-6.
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
    cell=$(basename "$source" .gds)
    netlist=${source%.gds}.cdl
    [ -f "$netlist" ] || continue
    report=$("$CLI" lvs run --path "$WORK/project" --layout "$cell" --netlist "$netlist" \
        --netlist-scale 1e-6 --rules "$HERE/sky130-subset.lvs" 2>&1) || true
    printf '%s\t%s\n' "$cell" "$report"
done <"$WORK/cells.list" >"$WORK/lvs.out"
python3 -I "$HERE/tally.py" <"$WORK/lvs.out"
