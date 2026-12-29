#!/usr/bin/env python3
"""Verify that a Linux ELF binary requires no GLIBC symbol newer than --max-glibc (default 2.31)."""

from __future__ import annotations

import argparse
import re
import shutil
import subprocess
import sys
from pathlib import Path

GLIBC_RE = re.compile(r"GLIBC_(\d+)\.(\d+)(?:\.(\d+))?")


def parse_version(text: str) -> tuple[int, int, int]:
    parts = [int(p) for p in text.strip().split(".")]
    while len(parts) < 3:
        parts.append(0)
    return (parts[0], parts[1], parts[2])


def extract_glibc_versions(binary: Path) -> set[tuple[int, int, int]]:
    tool = shutil.which("readelf")
    if tool:
        proc = subprocess.run(
            [tool, "-V", str(binary)],
            check=True,
            capture_output=True,
            text=True,
        )
        output = proc.stdout
    else:
        objdump = shutil.which("objdump")
        if not objdump:
            raise RuntimeError("Neither readelf nor objdump is available to inspect ELF GLIBC versions")
        proc = subprocess.run(
            [objdump, "-T", str(binary)],
            check=True,
            capture_output=True,
            text=True,
        )
        output = proc.stdout

    versions: set[tuple[int, int, int]] = set()
    for match in GLIBC_RE.finditer(output):
        major = int(match.group(1))
        minor = int(match.group(2))
        patch = int(match.group(3) or 0)
        versions.add((major, minor, patch))
    return versions


def fmt_version(ver: tuple[int, int, int]) -> str:
    return f"{ver[0]}.{ver[1]}" if ver[2] == 0 else f"{ver[0]}.{ver[1]}.{ver[2]}"


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify maximum ELF GLIBC symbol version")
    parser.add_argument("binary", type=Path, help="Path to ELF binary")
    parser.add_argument("--max-glibc", default="2.31", help="Maximum permitted GLIBC version (default: 2.31)")
    args = parser.parse_args()

    if not args.binary.is_file():
        print(f"ERROR: binary not found: {args.binary}", file=sys.stderr)
        return 1

    max_allowed = parse_version(args.max_glibc)
    versions = extract_glibc_versions(args.binary)
    if not versions:
        print(f"ERROR: no GLIBC version symbols detected in {args.binary} (unexpected for gnu target)", file=sys.stderr)
        return 1

    highest = max(versions)
    too_new = sorted(v for v in versions if v > max_allowed)
    sorted_all = ", ".join(fmt_version(v) for v in sorted(versions))
    print(f"GLIBC versions in {args.binary.name}: [{sorted_all}] (max={fmt_version(highest)}, limit={fmt_version(max_allowed)})")

    if too_new:
        bad = ", ".join(fmt_version(v) for v in too_new)
        print(
            f"ERROR: {args.binary} links against GLIBC version(s) above {fmt_version(max_allowed)}: {bad}",
            file=sys.stderr,
        )
        return 1

    print(f"OK: {args.binary.name} satisfies GLIBC <= {fmt_version(max_allowed)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
