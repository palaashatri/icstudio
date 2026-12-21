#!/usr/bin/env python3
"""Gate fixture generator (and optional CLI orchestrator) for the
LVS skeleton deck (--rules-from-cifintech) against the real sky130
``sky130_fd_sc_hd__inv_1`` standard cell.

What this script does, at run time only (no GDS/PDK bytes are vendored
in the repository):

1. Reads the user-local sky130A files under ``~/.ciel`` (overridable
   with --gds/--cdl/--cifintech):
   - ``libs.ref/sky130_fd_sc_hd/gds/sky130_fd_sc_hd.gds``
   - ``libs.ref/sky130_fd_sc_hd/cdl/sky130_fd_sc_hd.cdl``
   - ``libs.tech/magic/sky130A-cifin.tech``
2. With the user's klayout.db venv python (``~/.local/share/
   icstudio-tools/venv/bin/python``), writes a TEXT-stripped,
   single-cell GDS containing only cell ``sky130_fd_sc_hd__inv_1``
   (every other cell deleted, every text shape erased -- the stored
   layout model has no text geometry and the GDS reader rejects TEXT
   records) into the output directory (a fresh temp dir by default).
3. Extracts the ``sky130_fd_sc_hd__inv_1`` .SUBCKT block from the CDL
   and translates it into the bounded CDL subset this project's
   ``schematic import --format cdl`` accepts: ``.SUBCKT``/``.ENDS``
   become ``*.SUBCKT``/``*.ENDS`` and the ``*.PININFO`` comment
   directive (unsupported by the bounded reader) is dropped. Device
   lines, terminals, models and parameters are otherwise verbatim.
   Two variants are written:
   - ``inv_1.cdl``: w/l values verbatim (bare numbers).
   - ``inv_1-units.cdl``: bare w=/l= numbers gain an explicit ``u``
     (micrometre) suffix. Sky130 CDL dimension values are implicit
     micrometres, while this project's SPICE SI parser reads a bare
     number as metres; the ``u`` variant makes the units explicit
     without changing any value. Both variants are reported, so the
     units convention can never be mistaken for a topology/axis
     verdict.
4. If --cli is given (or the repo's debug binary exists and --run is
   passed), stages a fresh project per CDL variant, imports the
   stripped GDS (``layout import --format gds``) and the CDL
   (``schematic import --format cdl``), then runs
   ``lvs run --rules-from-cifintech <real sky130A-cifin.tech>`` and
   prints every command's exit status and output verbatim. The
   generated deck text flows through the normal compile/run path, so
   those runs also exercise generator -> deck -> run-id hashing.

Recorded results live in README.md next to this script (numbers
only, copied from actual runs). Generated fixture bytes are never
committed.

Recusals this gate does NOT check (by skeleton construction):
derived cifintech types (ndiff/pdiff/taps), polarity, bulk
connections, SPICE model names, and label names (TEXT shapes are
stripped and the skeleton binds no label layer). W/L comparison uses
the extractor's existing axis convention (rectangular channel:
L = min extent, W = max extent; polygon channel: W = wide-axis
extent, L = area / W). A mismatch isolated to a W/L swap or to the
bare-number units convention above is reported as a finding in the
README; the matcher is not adjusted to make this gate pass.
"""

import argparse
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

CELL = "sky130_fd_sc_hd__inv_1"
# Python mirror of the generator's fixed mask table (names only; the
# authoritative table is in rust/icstudio-lvs/src/deck.rs). Used here
# solely to report which known masks the real cifintech binds.
KNOWN_MASKS = [
    "LI", "MET1", "MET2", "MET3", "MET4", "MET5", "RDL",
    "CONT", "MCON", "VIA1", "VIA2", "VIA3", "VIA4",
    "POLY", "DIFF",
]


def find_source(explicit, patterns, what):
    if explicit:
        path = Path(explicit).expanduser()
        if not path.exists():
            raise SystemExit(f"{what} not found: {path}")
        return path
    ciel = Path.home() / ".ciel"
    hits = []
    for pattern in patterns:
        hits.extend(ciel.glob(pattern))
    # Prefer the sky130A tree when several versions are installed.
    hits = [h for h in hits if h.exists()]
    if not hits:
        raise SystemExit(
            f"could not locate {what} under {ciel}; pass it explicitly"
        )
    hits.sort(key=lambda p: ("/sky130A/" not in str(p), str(p)))
    return hits[0]


def make_stripped_gds(src_gds, dst_gds):
    import klayout.db as db

    layout = db.Layout()
    layout.read(str(src_gds))
    cell = layout.cell(CELL)
    if cell is None:
        raise SystemExit(f"cell {CELL} not present in {src_gds}")
    shapes_before = 0
    texts_erased = 0
    for layer_index in range(layout.layers()):
        for shape in list(cell.shapes(layer_index)):
            shapes_before += 1
            if shape.is_text():
                cell.shapes(layer_index).erase(shape)
                texts_erased += 1
    for other in list(layout.each_cell()):
        if other.name != CELL:
            layout.delete_cell(other.cell_index())
    tops = [c.name for c in layout.top_cells()]
    if tops != [CELL]:
        raise SystemExit(f"expected sole top cell {CELL}, got {tops}")
    layout.write(str(dst_gds))

    check = db.Layout()
    check.read(str(dst_gds))
    check_cell = check.cell(CELL)
    texts_left = 0
    layers_present = []
    for layer_index in range(check.layers()):
        info = check.get_info(layer_index)
        count = 0
        for shape in check_cell.shapes(layer_index):
            count += 1
            if shape.is_text():
                texts_left += 1
        if count:
            layers_present.append([info.layer, info.datatype, count])
    if texts_left:
        raise SystemExit(f"stripped GDS still contains {texts_left} text shapes")
    return {
        "source_gds": str(src_gds),
        "stripped_gds": str(dst_gds),
        "dbu_um": check.dbu,
        "shapes_before_strip": shapes_before,
        "text_shapes_erased": texts_erased,
        "layers_present_layer_datatype_count": layers_present,
    }


def extract_cdl(src_cdl):
    lines = src_cdl.read_text().splitlines()
    start = None
    end = None
    for i, line in enumerate(lines):
        stripped = line.strip()
        if re.match(rf"^\.SUBCKT\s+{re.escape(CELL)}\b", stripped):
            start = i
        elif start is not None and re.match(rf"^\.ENDS\s+{re.escape(CELL)}\b", stripped):
            end = i
            break
    if start is None or end is None:
        raise SystemExit(f"{CELL} .SUBCKT block not found in {src_cdl}")
    block = lines[start : end + 1]
    translated = []
    for line in block:
        stripped = line.strip()
        if stripped.startswith("*.PININFO"):
            # Comment directive the bounded CDL reader rejects.
            continue
        if stripped.startswith(".SUBCKT"):
            translated.append("*.SUBCKT" + stripped[len(".SUBCKT"):])
        elif stripped.startswith(".ENDS"):
            translated.append("*.ENDS" + stripped[len(".ENDS"):])
        else:
            translated.append(line)
    verbatim = "\n".join(translated) + "\n"
    # Units-explicit variant: bare w=/l= numbers (implicit microns in
    # sky130 CDL) gain an explicit 'u' suffix. Values are unchanged.
    units = re.sub(
        r"\b([wl])=(\d+(?:\.\d+)?)(?=[\s]|$)",
        r"\1=\2u",
        verbatim,
    )
    return verbatim, units


def calma_known_masks(cifintech):
    found = []
    for line in cifintech.read_text().splitlines():
        tokens = line.split()
        if tokens and tokens[0] == "calma" and len(tokens) == 4 and tokens[1] in KNOWN_MASKS:
            if tokens[1] not in [name for name, _, _ in found]:
                found.append((tokens[1], tokens[2], tokens[3]))
    return found


def run_cmd(cli, args, label):
    proc = subprocess.run(
        [str(cli), *args], capture_output=True, text=True, check=False
    )
    print(f"[$ {label}] exit={proc.returncode}")
    if proc.stdout.strip():
        print(proc.stdout.rstrip())
    if proc.stderr.strip():
        print(f"stderr: {proc.stderr.rstrip()}", file=sys.stderr)
    return proc


def run_gate(cli, stripped_gds, cdl_variants, cifintech, workdir):
    results = {}
    for variant, cdl_path in cdl_variants.items():
        project = workdir / f"project-{variant}"
        steps = [
            (
                "project create",
                ["project", "create", "--path", str(project),
                 "--name", f"lvs-skeleton-gate-{variant}"],
            ),
            (
                "layout import",
                ["layout", "import", "--path", str(project),
                 "--name", "inv_1", "--input", str(stripped_gds),
                 "--format", "gds"],
            ),
            (
                "schematic import",
                ["schematic", "import", "--path", str(project),
                 "--input", str(cdl_path), "--format", "cdl"],
            ),
            (
                "lvs run (--rules-from-cifintech)",
                ["lvs", "run", "--path", str(project),
                 "--layout", "inv_1", "--schematic", CELL,
                 "--rules-from-cifintech", str(cifintech)],
            ),
        ]
        variant_result = {}
        for label, args in steps:
            proc = run_cmd(cli, args, f"{variant}: {label}")
            variant_result[label] = {
                "exit": proc.returncode,
                "stdout": proc.stdout.strip(),
                "stderr": proc.stderr.strip(),
            }
            if proc.returncode != 0:
                break
        # Pretty-print the LVS JSON when the last step produced it.
        lvs_out = variant_result.get("lvs run (--rules-from-cifintech)", {}).get("stdout", "")
        if lvs_out:
            try:
                variant_result["lvs_parsed"] = json.loads(lvs_out)
            except json.JSONDecodeError:
                pass
        results[variant] = variant_result
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--gds", help="sky130_fd_sc_hd.gds (default: find under ~/.ciel)")
    parser.add_argument("--cdl", help="sky130_fd_sc_hd.cdl (default: find under ~/.ciel)")
    parser.add_argument("--cifintech", help="sky130A-cifin.tech (default: find under ~/.ciel)")
    parser.add_argument("--outdir", help="fixture output dir (default: fresh temp dir)")
    parser.add_argument("--cli", help="icstudio CLI binary to stage+run the gate with")
    parser.add_argument(
        "--run",
        action="store_true",
        help="also stage projects and run `lvs run` (needs a built CLI; see --cli)",
    )
    args = parser.parse_args()

    src_gds = find_source(
        args.gds,
        ["ciel/sky130/versions/*/sky130A/libs.ref/sky130_fd_sc_hd/gds/sky130_fd_sc_hd.gds",
         "ciel/sky130/versions/*/sky130B/libs.ref/sky130_fd_sc_hd/gds/sky130_fd_sc_hd.gds"],
        "sky130_fd_sc_hd.gds",
    )
    src_cdl = find_source(
        args.cdl,
        ["ciel/sky130/versions/*/sky130A/libs.ref/sky130_fd_sc_hd/cdl/sky130_fd_sc_hd.cdl",
         "ciel/sky130/versions/*/sky130B/libs.ref/sky130_fd_sc_hd/cdl/sky130_fd_sc_hd.cdl"],
        "sky130_fd_sc_hd.cdl",
    )
    cifintech = find_source(
        args.cifintech,
        ["ciel/sky130/versions/*/sky130A/libs.tech/magic/sky130A-cifin.tech"],
        "sky130A-cifin.tech",
    )

    outdir = Path(args.outdir) if args.outdir else Path(
        tempfile.mkdtemp(prefix="icstudio-lvs-skeleton-gate-")
    )
    outdir.mkdir(parents=True, exist_ok=True)

    report = {"outdir": str(outdir), "cifintech": str(cifintech)}
    report["known_calma_masks_first_occurrence"] = calma_known_masks(cifintech)
    report["gds"] = make_stripped_gds(src_gds, outdir / f"{CELL}-stripped.gds")

    verbatim, units = extract_cdl(src_cdl)
    verbatim_path = outdir / "inv_1.cdl"
    units_path = outdir / "inv_1-units.cdl"
    verbatim_path.write_text(verbatim)
    units_path.write_text(units)
    report["cdl"] = {
        "source_cdl": str(src_cdl),
        "verbatim_bare_numbers": str(verbatim_path),
        "units_explicit_u": str(units_path),
        "verbatim_text": verbatim,
    }

    if args.run:
        cli = args.cli
        if not cli:
            repo_root = Path(__file__).resolve().parents[3]
            candidate = repo_root / "rust" / "target" / "debug" / "icstudio-cli"
            cli = str(candidate) if candidate.exists() else None
        if not cli or not Path(cli).exists():
            raise SystemExit(
                "no CLI binary found; build it (`cargo build -p icstudio-cli`) "
                "or pass --cli PATH"
            )
        report["cli_runs"] = run_gate(
            cli,
            outdir / f"{CELL}-stripped.gds",
            {"verbatim": verbatim_path, "units": units_path},
            cifintech,
            outdir,
        )

    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
