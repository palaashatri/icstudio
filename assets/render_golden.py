#!/usr/bin/env python3
"""Render the golden draw lists to SVG previews.

The goldens under ``rust/icstudio-ui/tests/golden/`` are the deterministic
visual-QA snapshots of the schematic and layout scenes: ordered primitives
with explicit coordinates, colours and text. This script paints exactly those
recorded primitives into standalone SVG files under ``assets/preview/``.

The output is a rendering from deterministic scene data, not a live
screenshot of the gpui workbench.

Usage (from anywhere)::

    python3 assets/render_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

# Neutral page colour so white schematic instance boxes stay visible. This is
# presentation chrome; it is not part of the recorded draw list.
BACKGROUND = "#f7f7f8"
FONT_SIZE = 12

GOLDENS = (
    ("schematic_scene.json", "schematic_scene.svg"),
    ("layout_scene.json", "layout_scene.svg"),
)


def coord(value: float) -> str:
    """Shortest deterministic decimal for a canvas coordinate."""
    text = f"{float(value):.4f}".rstrip("0").rstrip(".")
    return "0" if text in {"", "-0"} else text


def svg_escape(text: str) -> str:
    """Escape text for XML character data and attribute values."""
    return (
        text.replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace('"', "&quot;")
        .replace("'", "&apos;")
    )


def points_text(points: list[list[float]]) -> str:
    return " ".join(f"{coord(x)},{coord(y)}" for x, y in points)


def primitive_svg(primitive: dict[str, Any]) -> str:
    kind = primitive["kind"]
    color = primitive["color"]
    if kind == "rect":
        return (
            f'  <rect x="{coord(primitive["x"])}" y="{coord(primitive["y"])}"'
            f' width="{coord(primitive["width"])}" height="{coord(primitive["height"])}"'
            f' fill="{color}"/>'
        )
    if kind == "polygon":
        return f'  <polygon points="{points_text(primitive["points"])}" fill="{color}"/>'
    if kind == "polyline":
        return (
            f'  <polyline points="{points_text(primitive["points"])}" fill="none"'
            f' stroke="{color}" stroke-width="{coord(primitive["width"])}"/>'
        )
    if kind == "dot":
        return (
            f'  <circle cx="{coord(primitive["x"])}" cy="{coord(primitive["y"])}"'
            f' r="{coord(primitive["radius"])}" fill="{color}"/>'
        )
    if kind == "text":
        # Draw-list text is anchored at its top-left corner; SVG text at its
        # baseline, so shift down by one font size.
        baseline = primitive["y"] + FONT_SIZE
        return (
            f'  <text x="{coord(primitive["x"])}" y="{coord(baseline)}"'
            f' font-family="system-ui, -apple-system, sans-serif"'
            f' font-size="{FONT_SIZE}" fill="{color}">'
            f'{svg_escape(primitive["text"])}</text>'
        )
    raise SystemExit(f"unknown draw-list primitive kind: {kind!r}")


def draw_list_svg(draw_list: dict[str, Any]) -> str:
    width = coord(draw_list["width"])
    height = coord(draw_list["height"])
    lines = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"'
        f' viewBox="0 0 {width} {height}">',
        "  <desc>Rendered from the deterministic draw-list golden;"
        " not a live screenshot of the ICStudio workbench.</desc>",
        f'  <rect x="0" y="0" width="{width}" height="{height}" fill="{BACKGROUND}"/>',
    ]
    lines.extend(primitive_svg(primitive) for primitive in draw_list["primitives"])
    lines.append("</svg>")
    return "\n".join(lines) + "\n"


def main() -> int:
    repository_root = Path(__file__).resolve().parent.parent
    golden_directory = repository_root / "rust" / "icstudio-ui" / "tests" / "golden"
    preview_directory = repository_root / "assets" / "preview"
    preview_directory.mkdir(parents=True, exist_ok=True)
    for golden_name, svg_name in GOLDENS:
        draw_list = json.loads(
            (golden_directory / golden_name).read_text(encoding="utf-8")
        )
        path = preview_directory / svg_name
        path.write_text(draw_list_svg(draw_list), encoding="utf-8")
        print(f"wrote {path.relative_to(repository_root)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
