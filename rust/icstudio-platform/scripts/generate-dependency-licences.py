#!/usr/bin/env python3
"""Regenerate the in-crate dependency licence allowlist from Cargo metadata.

For every locked package this records one SPDX id from the crate's declared
``license`` expression: the first term accepted by the permissive policy when
the expression offers one, otherwise the first term (which the policy then
rejects, by design). Terms are split on SPDX ``OR``/``AND`` and the legacy
``/`` disjunction.

Usage (from anywhere):
    python3 rust/icstudio-platform/scripts/generate-dependency-licences.py
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path

ALLOWED = (
    "0BSD",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "EPL-2.0",
    "ISC",
    "MIT",
)

HEADER = """\
# Dependency licence evidence for the locked Cargo graph.
# Format: <crate> <version> <SPDX-ID>  (one entry per locked package)
#
# Derived from each crate's declared `license` expression in its Cargo.toml,
# preferring a licence from the icstudio-platform permissive policy when the
# expression offers one, otherwise recording the first declared term. A crate
# with no entry here is a hard error: silence must never be read as "no
# licence".
#
# This is the fallback used by `license-check` and `sbom` when
# .project/dependency-licences.txt is absent. Regenerate after Cargo.lock
# changes with rust/icstudio-platform/scripts/generate-dependency-licences.py.
"""


def terms(expression: str) -> list[str]:
    normalized = expression.replace("(", " ").replace(")", " ")
    parts = re.split(r"\s+(?:OR|AND)\s+", normalized)
    result: list[str] = []
    for part in parts:
        for piece in part.split("/"):
            piece = piece.strip()
            if piece:
                result.append(piece)
    return result


def select(expression: str) -> str:
    candidates = terms(expression)
    for candidate in candidates:
        if candidate in ALLOWED:
            return candidate
    return candidates[0] if candidates else ""


def main() -> int:
    rust = Path(__file__).resolve().parents[2]
    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--locked"], cwd=rust
        )
    )
    rows = []
    for package in metadata["packages"]:
        expression = package.get("license") or ""
        if not expression:
            print(
                f"{package['name']}@{package['version']} declares no licence",
                file=sys.stderr,
            )
            return 1
        rows.append((package["name"], package["version"], select(expression)))
    rows.sort()
    destination = rust / "icstudio-platform/data/dependency-licences.txt"
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_text(
        HEADER + "".join(f"{name} {version} {licence}\n" for name, version, licence in rows)
    )
    print(f"wrote {len(rows)} entries to {destination}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
