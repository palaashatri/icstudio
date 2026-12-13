#!/usr/bin/env python3
"""Gate fixture generator (and optional CLI orchestrator) for the
PEX skeleton deck (``pex run --rules-from-extracttech FILE
--calma-file FILE``) against the real sky130
``sky130_fd_sc_hd__inv_1`` standard cell.

What this script does, at run time only (no GDS/PDK bytes are vendored
in the repository):

1. Reads the user-local sky130A files under ``~/.ciel`` (overridable
   with --gds/--extracttech/--calma-file):
   - ``libs.ref/sky130_fd_sc_hd/gds/sky130_fd_sc_hd.gds``
   - ``libs.tech/magic/sky130A-extract.tech``
   - ``libs.tech/magic/sky130A-cifin.tech``
2. With the user's klayout.db venv python (``~/.local/share/
   icstudio-tools/venv/bin/python``), writes a TEXT-stripped,
   single-cell GDS containing only cell ``sky130_fd_sc_hd__inv_1``
   (every other cell deleted, every text shape erased -- the stored
   layout model has no text geometry and the GDS reader rejects TEXT
   records) into the output directory (a fresh temp dir by default).
   This is the same strip the LVS skeleton gate performs
   (``../lvs-skeleton-gate/make_inv1_fixture.py``).
3. Computes a python *mirror census* of the generator's mapping
   rules (default-variant ``resist``/``defaultareacap``/
   ``defaultoverlap`` tables bridged to raw calma masks, both-values
   rule, contact set) and prints the deck text the mirror expects.
   The mirror is a reporting aid only: the authoritative deck is the
   one the Rust generator builds inside ``pex run``, and its effects
   are cross-checked here against the CLI totals and the persisted
   per-net report. The Rust unit tests in
   ``rust/icstudio-pex/src/deck.rs`` pin the generator's exact text
   on synthetic inputs exercising the same paths.
4. If --cli is given (or the repo's debug binary exists and --run is
   passed), stages a fresh project, imports the stripped GDS
   (``layout import --format gds``), then runs
   ``pex run --persist --rules-from-extracttech <real
   sky130A-extract.tech> --calma-file <real sky130A-cifin.tech>``
   and prints every command's exit status and output verbatim, plus
   the persisted full report's per-net resistances, ground
   capacitances, and coupling capacitances.

Recorded results live in README.md next to this script (numbers
only, copied from actual runs). Generated fixture bytes are never
committed.

Recusals this gate does NOT check (by skeleton construction):
perimeter/sidewall/side-overlap capacitance, substrate and
shielding terms, contact resistance (the deck grammar's ``contact``
directive carries none), labels (TEXT shapes are stripped and the
skeleton binds no label layer), corner-variant values, and derived
types with no raw mask (diffusion families, wells, type lists).
Ground capacitance is ``defaultareacap * area`` and coupling is the
area-overlap term only -- an area-to-ground approximation, not a
field solve and not signoff equivalence. PEX has no pass/fail
verdict; the gate criterion is finite, plausible numbers plus the
named recusals.
"""

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path

CELL = "sky130_fd_sc_hd__inv_1"
# Python mirrors of the generator's fixed tables in
# rust/icstudio-pex/src/deck.rs (authoritative there).
CONDUCTOR_MASKS = ["LI", "MET1", "MET2", "MET3", "MET4", "MET5", "RDL", "POLY"]
CONTACT_MASKS = ["CONT", "MCON", "VIA1", "VIA2", "VIA3", "VIA4"]
DERIVED_TO_MASK = {
    "ALLLI": "LI",
    "ALLM1": "MET1",
    "ALLM2": "MET2",
    "ALLM3": "MET3",
    "ALLM4": "MET4",
    "ALLM5": "MET5",
    "MRDL": "RDL",
    "ALLPOLYNONRES": "POLY",
    "RMP": "POLY",
}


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
    hits = [h for h in hits if h.exists()]
    if not hits:
        raise SystemExit(
            f"could not locate {what} under {ciel}; pass it explicitly"
        )
    # Prefer the sky130A tree when several versions are installed.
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


def derived_mask(token):
    """Mirror of the Rust derived-type -> calma-mask mapping."""
    if "," in token:
        return None
    token = token.lstrip("*")
    if token.startswith("(") and token.endswith(")"):
        token = token[1:-1]
    upper = token.upper()
    if upper in DERIVED_TO_MASK:
        return DERIVED_TO_MASK[upper]
    return upper if upper in CONDUCTOR_MASKS else None


def fmt_number(value):
    """Rust f64 Display-style rendering (never exponent form here)."""
    text = repr(float(value))
    if text.endswith(".0"):
        text = text[:-2]
    return text


def mirror_census(extract_path, calma_path):
    """Mirror census of the generator rules over the real files."""
    bindings = []  # (mask, layer, datatype, is_contact), first wins
    seen = set()
    for line in calma_path.read_text().splitlines():
        tokens = line.split()
        if not tokens or tokens[0] != "calma":
            continue
        name = tokens[1]
        if name in CONDUCTOR_MASKS:
            is_contact = False
        elif name in CONTACT_MASKS:
            is_contact = True
        else:
            continue
        if name in seen:
            continue
        seen.add(name)
        bindings.append((name, int(tokens[2]), int(tokens[3]), is_contact))

    resist = {}
    areacap = {}
    overlaps = []
    default_section = True
    for line in extract_path.read_text().splitlines():
        tokens = line.split()
        if not tokens:
            continue
        if tokens[0] == "variants":
            default_section = any("()" in tok for tok in tokens[1:])
            continue
        if not default_section:
            continue
        if tokens[0] == "resist" and len(tokens) in (3, 4) and "/" in tokens[1]:
            mask = derived_mask(tokens[1].split("/", 1)[0])
            if mask is not None and mask not in resist:
                resist[mask] = float(tokens[2])
        elif tokens[0] == "defaultareacap" and len(tokens) in (4, 6):
            # 6-token form (e.g. `defaultareacap nwell well dnwell
            # dwell 120`): value is the last token.
            mask = derived_mask(tokens[1])
            if mask is not None and mask not in areacap:
                areacap[mask] = float(tokens[-1])
        elif tokens[0] == "defaultoverlap" and len(tokens) == 6:
            a = derived_mask(tokens[1])
            b = derived_mask(tokens[3])
            if a is not None and b is not None:
                overlaps.append((a, b, float(tokens[5])))

    lines = ["ICSTUDIO_PEX\t1"]
    emitted = []
    omitted = []
    for name, layer, datatype, is_contact in bindings:
        if is_contact or name in emitted:
            continue
        if name in resist and name in areacap:
            lines.append(
                f"conductor\t{name}\t{layer}\t{datatype}\t"
                f"{fmt_number(resist[name] / 1000.0)}\t"
                f"{fmt_number(areacap[name] / 1000.0)}"
            )
            emitted.append(name)
        elif name in resist or name in areacap:
            have = "resist only" if name in resist else "areacap only"
            omitted.append([name, have])
    for name, layer, datatype, is_contact in bindings:
        if is_contact:
            lines.append(f"contact\t{name}\t{layer}\t{datatype}")
    pairs_seen = set()
    couplings = []
    for a, b, value in overlaps:
        if a == b or a not in emitted or b not in emitted:
            continue
        pair = tuple(sorted((a, b)))
        if pair in pairs_seen:
            continue
        pairs_seen.add(pair)
        lines.append(f"coupling\t{a}\t{b}\t{fmt_number(value / 1000.0)}")
        couplings.append([a, b, value / 1000.0])

    return {
        "resist_milliohms_per_sq_by_mask": resist,
        "areacap_aF_per_um2_by_mask": areacap,
        "emitted_conductors": emitted,
        "omitted_one_value_only": omitted,
        "emitted_coupling_count": len(couplings),
        "mappable_overlap_lines_before_emission_filter": len(overlaps),
        "mirror_deck_text": "\n".join(lines) + "\n",
    }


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


def run_gate(cli, stripped_gds, extracttech, calma, workdir):
    project = workdir / "project"
    steps = [
        (
            "project create",
            ["project", "create", "--path", str(project),
             "--name", "pex-skeleton-gate"],
        ),
        (
            "layout import",
            ["layout", "import", "--path", str(project),
             "--name", "inv_1", "--input", str(stripped_gds),
             "--format", "gds"],
        ),
        (
            "pex run (--rules-from-extracttech --calma-file, --persist)",
            ["pex", "run", "--path", str(project),
             "--layout", "inv_1",
             "--rules-from-extracttech", str(extracttech),
             "--calma-file", str(calma),
             "--persist"],
        ),
    ]
    result = {}
    for label, args in steps:
        proc = run_cmd(cli, [str(a) for a in args], label)
        result[label] = {
            "exit": proc.returncode,
            "stdout": proc.stdout.strip(),
            "stderr": proc.stderr.strip(),
        }
        if proc.returncode != 0:
            break
    pex_out = result.get(
        "pex run (--rules-from-extracttech --calma-file, --persist)", {}
    ).get("stdout", "")
    if pex_out:
        try:
            parsed = json.loads(pex_out)
            result["pex_summary_parsed"] = parsed
            run_id = parsed.get("persistedRun")
            if run_id:
                report_path = (
                    project / ".icstudio" / "pex" / run_id / "report.json"
                )
                result["persisted_report"] = json.loads(
                    report_path.read_text()
                )
        except (json.JSONDecodeError, FileNotFoundError) as error:
            result["parse_error"] = str(error)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--gds", help="sky130_fd_sc_hd.gds (default: find under ~/.ciel)")
    parser.add_argument(
        "--extracttech",
        help="sky130A-extract.tech (default: find under ~/.ciel)",
    )
    parser.add_argument(
        "--calma-file",
        help="sky130A-cifin.tech (default: find under ~/.ciel)",
    )
    parser.add_argument("--outdir", help="fixture output dir (default: fresh temp dir)")
    parser.add_argument("--cli", help="icstudio CLI binary to stage+run the gate with")
    parser.add_argument(
        "--run",
        action="store_true",
        help="also stage a project and run `pex run` (needs a built CLI; see --cli)",
    )
    args = parser.parse_args()

    src_gds = find_source(
        args.gds,
        ["ciel/sky130/versions/*/sky130A/libs.ref/sky130_fd_sc_hd/gds/sky130_fd_sc_hd.gds",
         "ciel/sky130/versions/*/sky130B/libs.ref/sky130_fd_sc_hd/gds/sky130_fd_sc_hd.gds"],
        "sky130_fd_sc_hd.gds",
    )
    extracttech = find_source(
        args.extracttech,
        ["ciel/sky130/versions/*/sky130A/libs.tech/magic/sky130A-extract.tech"],
        "sky130A-extract.tech",
    )
    calma = find_source(
        args.calma_file,
        ["ciel/sky130/versions/*/sky130A/libs.tech/magic/sky130A-cifin.tech"],
        "sky130A-cifin.tech",
    )

    outdir = Path(args.outdir) if args.outdir else Path(
        tempfile.mkdtemp(prefix="icstudio-pex-skeleton-gate-")
    )
    outdir.mkdir(parents=True, exist_ok=True)

    report = {
        "outdir": str(outdir),
        "extracttech": str(extracttech),
        "calma_file": str(calma),
    }
    report["mirror_census"] = mirror_census(extracttech, calma)
    report["gds"] = make_stripped_gds(src_gds, outdir / f"{CELL}-stripped.gds")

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
            extracttech,
            calma,
            outdir,
        )

    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
