"""Tallies `cell<TAB>icstudio-cli lvs run report` lines from stdin."""

import collections
import json
import sys

matched = 0
failures = collections.defaultdict(list)
cells = 0
for line in sys.stdin:
    cell, _, text = line.rstrip("\n").partition("\t")
    if not cell:
        continue
    cells += 1
    try:
        report = json.loads(text)
    except ValueError:
        failures["could not run: " + text.split(" at line")[0][:90]].append(cell)
        continue
    if report["matched"]:
        matched += 1
    else:
        kinds = sorted({m["kind"] for m in report.get("mismatches", [])})
        failures["mismatch: " + ",".join(kinds)].append(cell)
print(f"cells={cells} matched={matched}")
for reason, names in sorted(failures.items(), key=lambda item: -len(item[1])):
    short = [name.replace("sky130_fd_sc_hd__", "") for name in names]
    print(f"  {len(names)} {reason}: {' '.join(short)}")
