#!/bin/sh
# Reproducible exercise harness for issue #13.
#
# Builds the shipped icstudio-cli / icstudio-mcp binaries, creates a scratch
# ICStudio project under a mktemp directory, installs the committed fixture
# schematics (.icsch) and layouts (.gds) into that project's stores, and runs
# representative Cadence-exercise equivalents through the shipped CLI and MCP
# surfaces only. Prints PASS/FAIL per exercise and exits non-zero on failure.
#
# Usage:  sh .project/validation/exercise-harness/run.sh
#         bash .project/validation/exercise-harness/run.sh
# Env:    KEEP_SCRATCH=1   keep the scratch project (prints its path)
#
# There is no shipped "create schematic/layout" CLI command, so fixtures enter
# the project by copying the durable store formats (`.icsch` text and GDSII)
# into `.icstudio/schematics/` and `.icstudio/layouts/` of a project created
# with `icstudio-cli project create`. Everything simulated or checked after
# that point goes through the shipped CLI `simulate` command or MCP tools.

set -u

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 1
repo_root=$(CDPATH= cd -- "$script_dir/../../.." && pwd) || exit 1
rust_dir="$repo_root/rust"
fixtures="$script_dir/fixtures"
cli="$rust_dir/target/debug/icstudio-cli"
mcp="$rust_dir/target/debug/icstudio-mcp"
logs=""

scratch=$(mktemp -d "${TMPDIR:-/tmp}/icstudio-exercise.XXXXXX") || exit 1
cleanup() {
    if [ "${KEEP_SCRATCH:-0}" = "1" ]; then
        printf 'scratch kept at: %s\n' "$scratch"
    else
        rm -rf "$scratch"
    fi
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP

mkdir -p "$scratch/logs" || exit 1
logs="$scratch/logs"
proj="$scratch/project"

passes=0
failures=0
ex_fail=0

note_fail() {
    printf '  FAIL: %s\n' "$*"
    ex_fail=1
}

exercise_result() {
    # $1 = exercise name
    if [ "$ex_fail" -eq 0 ]; then
        printf 'PASS %s\n' "$1"
        passes=$((passes + 1))
    else
        printf 'FAIL %s\n' "$1"
        failures=$((failures + 1))
    fi
}

# --- numeric extraction from the compact one-line JSON the tools print ---

node_voltage() {
    # node_voltage FILE NODE -> voltage of NODE in an op summary
    awk -v node="$2" '
        {
            marker = "\"node\":\"" node "\",\"voltage\":"
            pos = index($0, marker)
            if (pos == 0) exit 1
            rest = substr($0, pos + length(marker))
            if (match(rest, /^-?[0-9]+(\.[0-9]*)?([eE][-+]?[0-9]+)?/)) {
                print substr(rest, RSTART, RLENGTH)
                exit 0
            }
            exit 1
        }' "$1"
}

signal_field() {
    # signal_field FILE SIGNAL FIELD -> FIELD of SIGNAL in a sweep summary
    awk -v sig="$2" -v fld="$3" '
        {
            name = "\"name\":\"" sig "\""
            pos = index($0, name)
            if (pos == 0) exit 1
            rest = substr($0, pos + length(name))
            marker = "\"" fld "\":"
            pos = index(rest, marker)
            if (pos == 0) exit 1
            rest = substr(rest, pos + length(marker))
            if (match(rest, /^-?[0-9]+(\.[0-9]*)?([eE][-+]?[0-9]+)?/)) {
                print substr(rest, RSTART, RLENGTH)
                exit 0
            }
            exit 1
        }' "$1"
}

json_number_after() {
    # json_number_after FILE MARKER -> first number after MARKER
    awk -v marker="$2" '
        {
            pos = index($0, marker)
            if (pos == 0) exit 1
            rest = substr($0, pos + length(marker))
            if (match(rest, /^-?[0-9]+(\.[0-9]*)?([eE][-+]?[0-9]+)?/)) {
                print substr(rest, RSTART, RLENGTH)
                exit 0
            }
            exit 1
        }' "$1"
}

approx() {
    # approx VALUE EXPECTED TOLERANCE
    [ -n "$1" ] && awk -v a="$1" -v b="$2" -v t="$3" \
        'BEGIN { d = a - b; if (d < 0) d = -d; exit !(d <= t) }'
}

abs_le() {
    # abs_le VALUE TOLERANCE
    approx "$1" 0 "$2"
}

contains() {
    # contains FILE SUBSTRING
    grep -q -F -- "$2" "$1"
}

check_contains() {
    # check_contains FILE SUBSTRING DESCRIPTION
    if ! contains "$1" "$2"; then
        note_fail "$3 (missing: $2)"
    fi
}

check_num() {
    # check_num DESCRIPTION VALUE EXPECTED TOLERANCE
    if ! approx "$2" "$3" "$4"; then
        note_fail "$1 (got: ${2:-<missing>}, expected $3 +/- $4)"
    fi
}

# --- build ---------------------------------------------------------------

printf '==> cargo build -p icstudio-cli -p icstudio-mcp (in rust/)\n'
if ! (CDPATH= cd -- "$rust_dir" && cargo build -p icstudio-cli -p icstudio-mcp); then
    printf 'FAIL build (cargo build in rust/)\n'
    exit 1
fi
if [ ! -x "$cli" ] || [ ! -x "$mcp" ]; then
    printf 'FAIL build (binaries missing after cargo build)\n'
    exit 1
fi

# --- scratch project ------------------------------------------------------

printf '==> scratch project under mktemp: %s\n' "$scratch"
if ! "$cli" project create --path "$proj" --name exercise-harness \
        >"$logs/project-create.json" 2>"$logs/project-create.err"; then
    printf 'FAIL setup (project create)\n'
    cat "$logs/project-create.err"
    exit 1
fi
mkdir -p "$proj/.icstudio/schematics" "$proj/.icstudio/layouts" || exit 1
cp "$fixtures"/*.icsch "$proj/.icstudio/schematics/" || exit 1
cp "$fixtures/layouts/inv.gds" "$fixtures/layouts/inv_bad.gds" \
    "$proj/.icstudio/layouts/" || exit 1

# --- exercise 1: CMOS inverter (op / dc / tran) --------------------------

ex_fail=0
printf '==> exercise: inverter\n'

"$cli" simulate --path "$proj" --schematic inverter --analysis op \
    >"$logs/inverter-op.json" 2>"$logs/inverter-op.err"
rc=$?
printf '  inverter op: %s\n' "$(cat "$logs/inverter-op.json")"
if [ "$rc" -ne 0 ]; then
    note_fail "inverter op exited $rc: $(cat "$logs/inverter-op.err")"
else
    check_contains "$logs/inverter-op.json" '"converged":true' "inverter op converged"
    check_num "inverter op out=1.8 at in=0" \
        "$(node_voltage "$logs/inverter-op.json" out)" 1.8 0.01
    check_num "inverter op in=0" \
        "$(node_voltage "$logs/inverter-op.json" in)" 0 0.001
fi

"$cli" simulate --path "$proj" --schematic inverter --analysis dc \
    --source VIN --start 0 --stop 1.8 --step 0.3 --output-node out \
    >"$logs/inverter-dc.json" 2>"$logs/inverter-dc.err"
rc=$?
printf '  inverter dc: %s\n' "$(cat "$logs/inverter-dc.json")"
if [ "$rc" -ne 0 ]; then
    note_fail "inverter dc exited $rc: $(cat "$logs/inverter-dc.err")"
else
    check_contains "$logs/inverter-dc.json" '"converged":true' "inverter dc converged"
    check_contains "$logs/inverter-dc.json" '"points":7' "inverter dc points"
    check_contains "$logs/inverter-dc.json" '"sweptNode":"in"' \
        "inverter dc sweptNode names the swept source node"
    check_contains "$logs/inverter-dc.json" '"transfer":{"node":"out"' \
        "inverter dc transfer curve for node out"
    check_num "inverter dc out first (in=0)" \
        "$(signal_field "$logs/inverter-dc.json" out first)" 1.8 0.01
    check_num "inverter dc out last (in=1.8)" \
        "$(signal_field "$logs/inverter-dc.json" out last)" 0 0.01
    check_num "inverter dc out max" \
        "$(signal_field "$logs/inverter-dc.json" out max)" 1.8 0.01
    om=$(signal_field "$logs/inverter-dc.json" out min)
    if [ -z "$om" ] || ! abs_le "$om" 0.01; then
        note_fail "inverter dc out min near 0 (got: ${om:-<missing>})"
    fi
fi

"$cli" simulate --path "$proj" --schematic inverter_pulse --analysis tran \
    --stop-time 2e-8 --time-step 1e-10 \
    >"$logs/inverter-tran.json" 2>"$logs/inverter-tran.err"
rc=$?
printf '  inverter tran: %s\n' "$(cat "$logs/inverter-tran.json")"
if [ "$rc" -ne 0 ]; then
    note_fail "inverter tran exited $rc: $(cat "$logs/inverter-tran.err")"
else
    check_contains "$logs/inverter-tran.json" '"converged":true' "inverter tran converged"
    check_num "inverter tran in max (pulse stimulus)" \
        "$(signal_field "$logs/inverter-tran.json" in max)" 1.8 0.01
    check_num "inverter tran out max" \
        "$(signal_field "$logs/inverter-tran.json" out max)" 1.8 0.01
    om=$(signal_field "$logs/inverter-tran.json" out min)
    if [ -z "$om" ] || ! abs_le "$om" 0.01; then
        note_fail "inverter tran out min near 0 (got: ${om:-<missing>})"
    fi
fi
exercise_result inverter

# --- exercise 2: 2-input NAND gate (op truth table + tran) ---------------

ex_fail=0
printf '==> exercise: nand2\n'

"$cli" simulate --path "$proj" --schematic nand --analysis op \
    >"$logs/nand-op.json" 2>"$logs/nand-op.err"
rc=$?
printf '  nand op (a=b=0): %s\n' "$(cat "$logs/nand-op.json")"
if [ "$rc" -ne 0 ]; then
    note_fail "nand op exited $rc: $(cat "$logs/nand-op.err")"
else
    check_contains "$logs/nand-op.json" '"converged":true' "nand op converged"
    check_num "nand op y=1.8 at a=b=0" \
        "$(node_voltage "$logs/nand-op.json" y)" 1.8 0.01
fi

"$cli" simulate --path "$proj" --schematic nand_high --analysis op \
    >"$logs/nand-high-op.json" 2>"$logs/nand-high-op.err"
rc=$?
printf '  nand op (a=b=1.8): %s\n' "$(cat "$logs/nand-high-op.json")"
if [ "$rc" -ne 0 ]; then
    note_fail "nand_high op exited $rc: $(cat "$logs/nand-high-op.err")"
else
    check_contains "$logs/nand-high-op.json" '"converged":true' "nand_high op converged"
    hv=$(node_voltage "$logs/nand-high-op.json" y)
    if [ -z "$hv" ] || ! abs_le "$hv" 0.01; then
        note_fail "nand op y=0 at a=b=1.8 (got: ${hv:-<missing>})"
    fi
fi

# a pulses high 0-6 ns, b pulses high 3-9 ns (period 16 ns): y must pull low
# only during the 3-6 ns overlap, so over the whole run y spans both rails.
"$cli" simulate --path "$proj" --schematic nand_pulse --analysis tran \
    --stop-time 1.6e-8 --time-step 1e-10 \
    >"$logs/nand-tran.json" 2>"$logs/nand-tran.err"
rc=$?
printf '  nand tran: %s\n' "$(cat "$logs/nand-tran.json")"
if [ "$rc" -ne 0 ]; then
    note_fail "nand tran exited $rc: $(cat "$logs/nand-tran.err")"
else
    check_contains "$logs/nand-tran.json" '"converged":true' "nand tran converged"
    check_num "nand tran a max" \
        "$(signal_field "$logs/nand-tran.json" a max)" 1.8 0.01
    check_num "nand tran b max" \
        "$(signal_field "$logs/nand-tran.json" b max)" 1.8 0.01
    check_num "nand tran y max" \
        "$(signal_field "$logs/nand-tran.json" y max)" 1.8 0.01
    ym=$(signal_field "$logs/nand-tran.json" y min)
    if [ -z "$ym" ] || ! abs_le "$ym" 0.01; then
        note_fail "nand tran y min near 0 during a=b=1 overlap (got: ${ym:-<missing>})"
    fi
fi
exercise_result nand2

# --- exercise 3: NMOS current mirror (op + dc) ---------------------------

ex_fail=0
printf '==> exercise: current_mirror\n'

"$cli" simulate --path "$proj" --schematic current_mirror --analysis op \
    >"$logs/mirror-op.json" 2>"$logs/mirror-op.err"
rc=$?
printf '  current_mirror op: %s\n' "$(cat "$logs/mirror-op.json")"
mirror_n1=""
if [ "$rc" -ne 0 ]; then
    note_fail "current_mirror op exited $rc: $(cat "$logs/mirror-op.err")"
else
    check_contains "$logs/mirror-op.json" '"converged":true' "mirror op converged"
    mirror_n1=$(node_voltage "$logs/mirror-op.json" n1)
    mirror_out=$(node_voltage "$logs/mirror-op.json" out)
    if [ -z "$mirror_n1" ]; then
        note_fail "mirror op n1 voltage missing"
    elif ! awk -v v="$mirror_n1" 'BEGIN { exit !(v > 0.2 && v < 0.9) }'; then
        note_fail "mirror op n1 in (0.2, 0.9) V (got: $mirror_n1)"
    fi
    check_num "mirror op out copies n1 (matched devices, equal drains)" \
        "$mirror_out" "${mirror_n1:-0}" 0.001
    if [ -n "$mirror_n1" ]; then
        ref_ua=$(awk -v v="$mirror_n1" 'BEGIN { printf "%.4f", (1.8 - v) / 10000 * 1e6 }')
        printf '  mirror reference current at VDD=1.8: %s uA ((1.8-n1)/10k)\n' "$ref_ua"
    fi
fi

"$cli" simulate --path "$proj" --schematic current_mirror --analysis dc \
    --source VDD --start 0.6 --stop 1.8 --step 0.3 --output-node n1 \
    >"$logs/mirror-dc.json" 2>"$logs/mirror-dc.err"
rc=$?
printf '  current_mirror dc: %s\n' "$(cat "$logs/mirror-dc.json")"
if [ "$rc" -ne 0 ]; then
    note_fail "current_mirror dc exited $rc: $(cat "$logs/mirror-dc.err")"
else
    check_contains "$logs/mirror-dc.json" '"converged":true' "mirror dc converged"
    check_contains "$logs/mirror-dc.json" '"points":5' "mirror dc points"
    check_contains "$logs/mirror-dc.json" '"sweptNode":"vdd"' \
        "mirror dc sweptNode names the swept source node"
    check_contains "$logs/mirror-dc.json" '"transfer":{"node":"n1"' \
        "mirror dc transfer curve for node n1"
    dc_first=$(signal_field "$logs/mirror-dc.json" n1 first)
    dc_last=$(signal_field "$logs/mirror-dc.json" n1 last)
    if [ -z "$dc_first" ] || [ -z "$dc_last" ] || \
        ! awk -v a="$dc_first" -v b="$dc_last" 'BEGIN { exit !(b > a) }'; then
        note_fail "mirror dc n1 rises with VDD (first=${dc_first:-<missing>}, last=${dc_last:-<missing>})"
    fi
    check_num "mirror dc out last copies n1 last" \
        "$(signal_field "$logs/mirror-dc.json" out last)" "${dc_last:-0}" 0.001
    if [ -n "$mirror_n1" ]; then
        check_num "mirror dc n1 at VDD=1.8 matches op n1" "$dc_last" "$mirror_n1" 0.001
    fi
fi
exercise_result current_mirror

# --- exercises 4-6: layout DRC / LVS / PEX over MCP -----------------------

printf '==> exercise: layout checks via MCP (drc.run, lvs.run, pex.run)\n'

deck_json() {
    # deck_json FILE -> deck text escaped for embedding in a JSON string
    awk '
        BEGIN { tab = sprintf("%c", 9) }
        {
            line = $0
            gsub(/\\/, "\\\\", line)
            gsub(/"/, "\\\"", line)
            gsub(tab, "\\t", line)
            printf "%s\\n", line
        }' "$1"
}

drc_deck_json=$(deck_json "$fixtures/decks/inverter.drc")
lvs_deck_json=$(deck_json "$fixtures/decks/inverter.lvs")
pex_deck_json=$(deck_json "$fixtures/decks/inverter.pex")

{
    printf '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"drc.run","arguments":{"layout":"inv","rules":"%s","persist":true}}}\n' "$drc_deck_json"
    printf '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"drc.run","arguments":{"layout":"inv_bad","rules":"%s","persist":true}}}\n' "$drc_deck_json"
    printf '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"lvs.run","arguments":{"layout":"inv","schematic":"inverter_layout","rules":"%s","persist":true}}}\n' "$lvs_deck_json"
    printf '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"pex.run","arguments":{"layout":"inv","schematic":"inverter_layout","rules":"%s","persist":true}}}\n' "$pex_deck_json"
} >"$logs/mcp-requests.jsonl"

mcp_rc=0
ICSTUDIO_PROJECT_ROOT="$repo_root" ICSTUDIO_ACTIVE_PROJECT="$proj" \
    "$mcp" <"$logs/mcp-requests.jsonl" \
    >"$logs/mcp-responses.jsonl" 2>"$logs/mcp.err" || mcp_rc=$?
printf '  mcp responses:\n'
while IFS= read -r mcp_line; do
    printf '    %s\n' "$mcp_line"
done <"$logs/mcp-responses.jsonl"
if [ "$mcp_rc" -ne 0 ]; then
    printf '  mcp stderr: %s\n' "$(cat "$logs/mcp.err")"
fi

sed -n '1p' "$logs/mcp-responses.jsonl" >"$logs/drc-inv.json"
sed -n '2p' "$logs/mcp-responses.jsonl" >"$logs/drc-inv_bad.json"
sed -n '3p' "$logs/mcp-responses.jsonl" >"$logs/lvs-inv.json"
sed -n '4p' "$logs/mcp-responses.jsonl" >"$logs/pex-inv.json"

# DRC: clean layout has no violations; the seeded 5-dbu-wide metal strip in
# inv_bad must produce exactly one W1 min_width violation.
ex_fail=0
if [ "$mcp_rc" -ne 0 ]; then
    note_fail "mcp exited $mcp_rc"
fi
check_contains "$logs/drc-inv.json" '"isError":false' "drc inv response ok"
check_contains "$logs/drc-inv.json" '"violationCount":0' "drc inv clean"
check_contains "$logs/drc-inv.json" '"checkedRules":3' "drc inv checkedRules"
check_contains "$logs/drc-inv.json" '"persistedRun":"inv-drc-' "drc inv persisted"
check_contains "$logs/drc-inv_bad.json" '"violationCount":1' "drc inv_bad one violation"
check_contains "$logs/drc-inv_bad.json" '"W1":1' "drc inv_bad violation is W1 min_width"
exercise_result layout_drc

# LVS: extracted devices from inv must match inverter_layout (2 MOSFETs).
ex_fail=0
if [ "$mcp_rc" -ne 0 ]; then
    note_fail "mcp exited $mcp_rc"
fi
check_contains "$logs/lvs-inv.json" '"isError":false' "lvs response ok"
check_contains "$logs/lvs-inv.json" '"matched":true' "lvs matched"
check_contains "$logs/lvs-inv.json" '"extractedDevices":2' "lvs extractedDevices"
check_contains "$logs/lvs-inv.json" '"matchedDevices":2' "lvs matchedDevices"
check_contains "$logs/lvs-inv.json" '"mismatchCount":0' "lvs mismatchCount"
exercise_result layout_lvs

# PEX: extraction over the same layout/deck must report the four labelled
# metal nets with positive total resistance, and persist a back-annotated
# netlist (post-layout simulation of that netlist is NOT claimed: the shipped
# simulate surface takes stored schematics, not PEX output).
ex_fail=0
if [ "$mcp_rc" -ne 0 ]; then
    note_fail "mcp exited $mcp_rc"
fi
check_contains "$logs/pex-inv.json" '"isError":false' "pex response ok"
check_contains "$logs/pex-inv.json" '"nets":4' "pex nets"
check_contains "$logs/pex-inv.json" '"net":"out"' "pex out net present"
pex_r=$(json_number_after "$logs/pex-inv.json" '"totalResistance":')
if [ -z "$pex_r" ] || ! awk -v v="$pex_r" 'BEGIN { exit !(v > 0) }'; then
    note_fail "pex totalResistance > 0 (got: ${pex_r:-<missing>})"
fi
set -- "$proj"/.icstudio/pex/*/backannotated.spice
if [ ! -f "$1" ]; then
    note_fail "pex persisted backannotated.spice not found under .icstudio/pex/"
fi
exercise_result layout_pex

printf 'SUMMARY: %s passed, %s failed\n' "$passes" "$failures"
if [ "$failures" -ne 0 ]; then
    exit 1
fi
exit 0
