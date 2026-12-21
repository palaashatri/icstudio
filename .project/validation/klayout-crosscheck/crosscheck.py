#!/usr/bin/env python3
"""External KLayout cross-check for the ICStudio GDSII/OASIS writers.

Reads the deterministic fixture produced by
``rust/icstudio-project/examples/gds_crosscheck_fixture.rs`` with
``klayout.db`` (user-supplied GPLv3 binary package; see README.md in this
directory) and asserts the measured cells, per-cell shape counts by
(layer, datatype), polygon vertex sets/counts, path geometry, instance
placements and database unit against the hardcoded fixture spec below.

Usage:
    python crosscheck.py <fixture.gds> <fixture.oasis>
        [--lef <file.lef>] [--lef-json <dump.json>]
        [--sky130-gds <sky130_fd_pr.gds>]

``--lef-json`` is the stdout of ``lef_crosscheck_dump.rs`` run on the same
LEF as ``--lef``. ``--sky130-gds`` enables an oracle-side sanity read of a
Sky130 ``sky130_fd_pr`` GDS library (no ICStudio equivalence is claimed).

Exit code is non-zero iff any checked expectation mismatches. Named skips
(no accessor on the oracle side) are printed and do not fail the run.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
import tempfile
from collections import Counter
from pathlib import Path

import klayout.db as db

# --------------------------------------------------------------------------
# Hardcoded fixture spec (must match gds_crosscheck_fixture.rs exactly)
# --------------------------------------------------------------------------

EXPECTED_DBU_METERS = 1e-9
EXPECTED_DBU_MICRONS = 0.001  # klayout.db Layout.dbu is in micrometres
EXPECTED_TOP = "TOP"
EXPECTED_CELLS = {"LEAF", "MID", "TOP"}

# (cell) -> {(layer, datatype): [shape, ...]}
# shape tuples: ("box", p1, p2) | ("path", width, points) |
#               ("polygon", points)  -- points compared as a set.
EXPECTED_SHAPES: dict[str, dict[tuple[int, int], list[tuple]]] = {
    "LEAF": {
        (1, 0): [
            ("box", (0, 0), (100, 50)),
            ("box", (200, 0), (300, 50)),
        ],
        (2, 7): [("path", 20, [(0, 0), (100, 50), (200, 0)])],
        (3, 1): [("polygon", [(0, 0), (30, 0), (15, 40)])],
    },
    "MID": {
        (10, 2): [("box", (-10, -10), (10, 10))],
    },
    "TOP": {
        (20, 3): [("polygon", [(0, 0), (100, 0), (100, 100), (0, 100), (50, 50)])],
    },
}

# (cell) -> [(target_cell, (dx, dy), klayout_rot, klayout_mirror), ...]
# klayout Trans.rot: 0=R0, 1=R90, 2=R180, 3=R270, 4=MX (mirror, angle 0), ...
EXPECTED_INSTANCES: dict[str, list[tuple[str, tuple[int, int], int, bool]]] = {
    "LEAF": [],
    "MID": [("LEAF", (500, -250), 1, False)],
    "TOP": [
        ("MID", (0, 0), 0, False),
        ("LEAF", (-500, 250), 4, True),
    ],
}

# Small synthetic tech LEF used only to probe what klayout.db exposes for
# LEF LAYER statements (WIDTH/SPACING/PITCH/DIRECTION). Not a Sky130 file.
SYNTHETIC_TECH_LEF = """\
VERSION 5.7 ;
BUSBITCHARS "[]" ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER met1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  WIDTH 0.14 ;
  SPACING 0.14 ;
  PITCH 0.28 ;
END met1
LAYER via1
  TYPE CUT ;
  WIDTH 0.15 ;
  SPACING 0.17 ;
END via1
LAYER met2
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  WIDTH 0.14 ;
  SPACING 0.14 ;
  PITCH 0.28 ;
END met2
END LIBRARY
"""

LEF_WIDTH_ATTRS = ("width", "spacing", "pitch", "direction", "width_um", "spacing_um", "pitch_um")


class Report:
    def __init__(self) -> None:
        self.failures: list[str] = []
        self.skips: list[str] = []

    def check(self, label: str, ok: bool, detail: str = "") -> None:
        status = "PASS" if ok else "FAIL"
        line = f"[{status}] {label}" + (f" -- {detail}" if detail else "")
        print(line)
        if not ok:
            self.failures.append(line)

    def skip(self, label: str, reason: str) -> None:
        line = f"[SKIP] {label} -- {reason}"
        print(line)
        self.skips.append(line)


def point_xy(pt: object) -> tuple[int, int]:
    return (int(pt.x), int(pt.y))  # type: ignore[attr-defined]


def shape_info(shape: object) -> tuple:
    """Normalise a klayout shape to the EXPECTED_SHAPES tuple forms."""
    if shape.is_box():  # type: ignore[attr-defined]
        box = shape.box  # type: ignore[attr-defined]
        return ("box", point_xy(box.p1), point_xy(box.p2))
    if shape.is_path():  # type: ignore[attr-defined]
        path = shape.path  # type: ignore[attr-defined]
        pts = [point_xy(pt) for pt in path.each_point()]
        return ("path", int(path.width), pts)
    if shape.is_polygon():  # type: ignore[attr-defined]
        poly = shape.polygon  # type: ignore[attr-defined]
        pts = [point_xy(poly.point_hull(i)) for i in range(poly.num_points_hull())]
        return ("polygon", pts)
    return ("other", str(shape.type()))  # type: ignore[attr-defined]


def shapes_equal(expected: tuple, measured: tuple) -> bool:
    if expected[0] != measured[0]:
        return False
    if expected[0] == "polygon":
        return sorted(expected[1]) == sorted(measured[1])
    return expected == measured


def check_one_layout(label: str, path: Path, report: Report) -> None:
    print(f"== {label}: {path} ==")
    layout = db.Layout()
    try:
        layout.read(str(path))
    except Exception as exc:  # klayout raises RuntimeError on unreadable input
        report.check(
            f"{label} readable by klayout.db",
            False,
            f"{type(exc).__name__}: {exc} (file={path})",
        )
        return
    report.check(f"{label} readable by klayout.db", True)

    measured_dbu = float(layout.dbu)
    report.check(
        f"{label} dbu (microns)",
        math.isclose(measured_dbu, EXPECTED_DBU_MICRONS, rel_tol=0.0, abs_tol=1e-12),
        f"measured={measured_dbu!r} expected={EXPECTED_DBU_MICRONS!r} "
        f"(= {EXPECTED_DBU_METERS:g} m per DBU)",
    )

    cell_names = {cell.name for cell in layout.each_cell()}
    report.check(
        f"{label} cell names",
        cell_names == EXPECTED_CELLS,
        f"measured={sorted(cell_names)} expected={sorted(EXPECTED_CELLS)}",
    )
    top_names = sorted(cell.name for cell in layout.top_cells())
    report.check(
        f"{label} top cell",
        top_names == [EXPECTED_TOP],
        f"measured={top_names} expected=['{EXPECTED_TOP}']",
    )

    cells = {cell.name: cell for cell in layout.each_cell()}
    layer_info = {idx: layout.get_info(idx) for idx in layout.layer_indexes()}

    for cell_name in sorted(EXPECTED_CELLS):
        cell = cells.get(cell_name)
        if cell is None:
            report.check(f"{label} cell {cell_name} present", False, "missing")
            continue

        measured_shapes: dict[tuple[int, int], list[tuple]] = {}
        for layer_idx, info in layer_info.items():
            for shape in cell.shapes(layer_idx):
                key = (int(info.layer), int(info.datatype))
                measured_shapes.setdefault(key, []).append(shape_info(shape))

        expected_shapes = EXPECTED_SHAPES[cell_name]
        measured_counts = {k: len(v) for k, v in sorted(measured_shapes.items())}
        expected_counts = {k: len(v) for k, v in sorted(expected_shapes.items())}
        report.check(
            f"{label} {cell_name} shape counts by (layer,datatype)",
            measured_counts == expected_counts,
            f"measured={measured_counts} expected={expected_counts}",
        )
        for key in sorted(expected_shapes):
            got = measured_shapes.get(key, [])
            for want in expected_shapes[key]:
                ok = any(shapes_equal(want, have) for have in got)
                report.check(
                    f"{label} {cell_name} L{key[0]}/{key[1]} {want[0]} {want[1:]}",
                    ok,
                    "" if ok else f"measured={got}",
                )

        measured_insts = []
        for inst in cell.each_inst():
            trans = inst.trans
            measured_insts.append(
                (
                    layout.cell_name(inst.cell_index),
                    (int(trans.disp.x), int(trans.disp.y)),
                    int(trans.rot),
                    bool(trans.mirror),
                )
            )
        expected_insts = EXPECTED_INSTANCES[cell_name]
        report.check(
            f"{label} {cell_name} instances (target, disp, rot, mirror)",
            measured_insts == expected_insts,
            f"measured={measured_insts} expected={expected_insts}",
        )


def probe_klayout_lef(path: Path, report: Report, label: str) -> db.Layout | None:
    """Read a LEF with klayout.db and report what layer data is exposed."""
    layout = db.Layout()
    try:
        layout.read(str(path))
    except Exception as exc:
        print(f"[INFO] {label}: klayout.db Layout.read failed: {type(exc).__name__}: {exc}")
        return None
    infos = []
    for idx in layout.layer_indexes():
        info = layout.get_info(idx)
        infos.append(f"{info.name!r} L{info.layer}/{info.datatype}")
    print(
        f"[INFO] {label}: klayout cells={layout.cells()} "
        f"top_cells={len(layout.top_cells())} dbu={layout.dbu} layers={len(infos)}"
    )
    for line in infos:
        print(f"       layerinfo {line}")
    exposed = [a for a in LEF_WIDTH_ATTRS if hasattr(db.LayerInfo, a)]
    if exposed:
        print(f"[INFO] {label}: LayerInfo exposes width-like attrs {exposed}")
    else:
        report.skip(
            f"{label} per-layer WIDTH/SPACING/PITCH/DIRECTION from klayout.db",
            "klayout.db LEF reading exists (Layout.read + LEFDEFReaderConfiguration) but "
            "LayerInfo exposes only name/layer/datatype "
            f"(attrs={[a for a in dir(db.LayerInfo) if not a.startswith('_')]}); "
            "no width/spacing/pitch/direction accessor",
        )
    return layout


def check_lef(args: argparse.Namespace, report: Report) -> None:
    print("== LEF ==")
    # Embedded synthetic tech-LEF probe: proves the accessor question
    # independently of PDK file availability.
    with tempfile.NamedTemporaryFile(
        "w", suffix=".lef", delete=False, encoding="utf-8"
    ) as handle:
        handle.write(SYNTHETIC_TECH_LEF)
        synth_path = Path(handle.name)
    try:
        probe_klayout_lef(synth_path, report, "synthetic tech LEF (embedded probe)")
    finally:
        synth_path.unlink(missing_ok=True)

    if args.lef is not None:
        probe_klayout_lef(Path(args.lef), report, f"LEF {args.lef}")
    else:
        print("[INFO] no --lef argument given; only the embedded probe was run")

    if args.lef_json is not None:
        data = json.loads(Path(args.lef_json).read_text(encoding="utf-8"))
        layers = data.get("layers")
        if not isinstance(layers, list):
            report.check("lef-json shape", False, f"expected object with 'layers' list, got {data!r}")
            return
        print(f"[INFO] ICStudio lef_crosscheck_dump layers ({args.lef_json}):")
        for layer in layers:
            print(
                "       ours "
                f"name={layer.get('name')!r} width={layer.get('width')!r} "
                f"spacing={layer.get('spacing')!r} pitch={layer.get('pitch')!r} "
                f"direction={layer.get('direction')!r}"
            )
        print("       oracle side: see SKIP above (no width/spacing/pitch/direction accessor)")
    else:
        report.skip(
            "LEF dump comparison",
            "no --lef-json given (produce it with lef_crosscheck_dump.rs on a LEF "
            "in the bounded subset accepted by icstudio-project)",
        )


def check_sky130_sanity(path_str: str, report: Report) -> None:
    label = "sky130 sanity (oracle side only)"
    print(f"== {label}: {path_str} ==")
    layout = db.Layout()
    try:
        layout.read(path_str)
    except Exception as exc:
        report.check(f"{label} readable", False, f"{type(exc).__name__}: {exc}")
        return
    total_shapes = 0
    per_layer: Counter[tuple[int, int]] = Counter()
    target_shapes = 0
    target_name = "sky130_fd_pr__cap_vpp_02p4x04p6_m1m2_noshield"
    for cell in layout.each_cell():
        for idx in layout.layer_indexes():
            info = layout.get_info(idx)
            count = sum(1 for _ in cell.shapes(idx))
            total_shapes += count
            per_layer[(int(info.layer), int(info.datatype))] += count
            if cell.name == target_name:
                target_shapes += count
    print(
        f"[INFO] {label}: cells={layout.cells()} top_cells={len(layout.top_cells())} "
        f"dbu={layout.dbu} total_shapes={total_shapes} "
        f"layers={sorted(per_layer.items())}"
    )
    report.check(
        f"{label} at least one cell with shapes",
        layout.cells() > 0 and total_shapes > 0,
        f"cells={layout.cells()} shapes={total_shapes}",
    )
    report.check(
        f"{label} cell {target_name} present with shapes",
        target_shapes > 0,
        f"shapes in target cell={target_shapes}",
    )
    report.check(
        f"{label} dbu is 0.001 microns (1 nm)",
        math.isclose(float(layout.dbu), 0.001, rel_tol=0.0, abs_tol=1e-12),
        f"measured={layout.dbu!r}",
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gds", help="fixture GDS written by gds_crosscheck_fixture.rs")
    parser.add_argument("oasis", help="fixture OASIS written by gds_crosscheck_fixture.rs")
    parser.add_argument("--lef", help="LEF to read with klayout.db (e.g. a Sky130 macro LEF)")
    parser.add_argument("--lef-json", help="JSON output of lef_crosscheck_dump.rs for --lef")
    parser.add_argument(
        "--sky130-gds",
        help="oracle-side sanity: Sky130 sky130_fd_pr.gds library read by klayout.db",
    )
    args = parser.parse_args(argv)

    print(f"klayout.db version: {getattr(db, '__version__', 'unknown')}")
    report = Report()
    check_one_layout("GDS", Path(args.gds), report)
    check_one_layout("OASIS", Path(args.oasis), report)
    check_lef(args, report)
    if args.sky130_gds is not None:
        check_sky130_sanity(args.sky130_gds, report)
    else:
        report.skip("sky130 GDS sanity", "no --sky130-gds argument given")

    print("== summary ==")
    print(f"failures: {len(report.failures)}")
    for line in report.failures:
        print(f"  {line}")
    print(f"named skips: {len(report.skips)}")
    for line in report.skips:
        print(f"  {line}")
    if report.failures:
        print("RESULT: FAIL")
        return 1
    print("RESULT: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
