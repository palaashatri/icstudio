"""Negative control: every cell that matches its CDL netlist must stop
matching when one transistor in the netlist is changed.

Usage: negative.py ICSTUDIO_CLI SKY130_GDS_WORK_DIRECTORY
"""

import collections
import glob
import json
import os
import subprocess
import sys

CLI, WORK = sys.argv[1], sys.argv[2]
HERE = os.path.dirname(os.path.abspath(__file__))
SCRATCH = os.path.join(WORK, "negative")
os.makedirs(SCRATCH, exist_ok=True)


def run(cell, netlist):
    result = subprocess.run(
        [CLI, "lvs", "run", "--path", os.path.join(WORK, "project"),
         "--layout", cell, "--netlist", netlist, "--netlist-scale", "1e-6",
         "--rules", os.path.join(HERE, "sky130-subset.lvs")],
        capture_output=True, text=True)
    return json.loads(result.stdout)["matched"] if result.stdout else None


def rewire(devices, ports):
    """The first device's gate moves to another net of the cell."""
    gate = devices[0][2]
    others = [p for p in ports if p != gate and p not in ("VNB", "VPB")]
    devices[0][2] = others[0]


def widen(devices, ports):
    """The first device is 30% wider."""
    for index, token in enumerate(devices[0]):
        if token.startswith("w="):
            devices[0][index] = f"w={float(token[2:]) * 1.3}"


def drop(devices, ports):
    """One transistor is missing."""
    del devices[0]


def swap_gates(devices, ports):
    """Two transistors with different gates and different channels exchange
    gates. (Between parallel transistors the swap changes nothing.)"""
    for other in devices[1:]:
        channel = {devices[0][1], devices[0][3]}
        if (other[2] != devices[0][2] and other[5] == devices[0][5]
                and {other[1], other[3]} != channel):
            devices[0][2], other[2] = other[2], devices[0][2]
            return
    raise LookupError("no two gates to swap")


outcome = collections.defaultdict(list)
for source in sorted(glob.glob(os.path.join(WORK, "pdk", "cells", "*", "*.cdl"))):
    cell = os.path.basename(source)[:-4]
    text = open(source).read().replace("\n+", " ")
    if run(cell, source) is not True:
        continue
    lines = text.splitlines()
    at = [i for i, line in enumerate(lines) if line.startswith("M")]
    if not at:
        continue
    ports = next(l for l in lines if l.upper().startswith(".SUBCKT")).split()[2:]
    for mutation in (rewire, widen, drop, swap_gates):
        devices = [lines[i].split() for i in at]
        try:
            mutation(devices, ports)
        except (LookupError, IndexError):
            continue
        changed = lines[: at[0]] + [" ".join(d) for d in devices] + lines[at[-1] + 1:]
        path = os.path.join(SCRATCH, f"{cell}.{mutation.__name__}.cdl")
        open(path, "w").write("\n".join(changed) + "\n")
        verdict = run(cell, path)
        outcome[(mutation.__name__, verdict)].append(cell)

for (name, verdict), cells in sorted(outcome.items(), key=lambda item: str(item[0])):
    word = {True: "ACCEPTED", False: "rejected", None: "could not run"}[verdict]
    short = [] if verdict is False else [c.replace("sky130_fd_sc_hd__", "") for c in cells]
    print(f"{name}: {len(cells)} {word} {' '.join(short)}".rstrip())
