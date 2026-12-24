"""Tallies `icstudio-cli drc run` JSON reports read one per line from stdin."""

import collections
import json
import sys

cells = clean = 0
rules = collections.Counter()
flagged = []
for line in sys.stdin:
    if not line.strip():
        continue
    report = json.loads(line)
    cells += 1
    clean += report["violationCount"] == 0
    rules.update(report["byRule"])
    if report["violationCount"]:
        flagged.append((report["layout"], report["byRule"]))
print(f"cells={cells} clean={clean} violations={dict(sorted(rules.items()))}")
for name, by_rule in flagged:
    print(f"  {name} {by_rule}")
