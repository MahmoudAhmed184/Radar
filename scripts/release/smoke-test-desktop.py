#!/usr/bin/env python3
"""Cross-platform packaged headless smoke-launch verifier for radar-desktop (#108).

Boots the packaged binary (or AppImage / macOS .app executable, optionally under Rosetta on macOS)
headlessly against a seeded temporary SQLite database, validating:
  1. `--version` banner matches `radar-desktop <version> (<channel>)`
  2. `--stage-warm` exits 0
  3. `--smoke-check --tree <json>` against `RADAR_DB_PATH` opens & migrates SQLite, initializes
     BoringSSL/wreq, loads embedded OpenCode fonts, steps settled Rune layout frames, emits zero
     warnings, and renders the seeded job title in the element tree.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

DEFAULT_EXPECTED_TITLE = "Radar Packaged Smoke Test Listing"


def build_cmd(binary: Path, rosetta: bool, extra_args: list[str]) -> list[str]:
    cmd: list[str] = []
    if rosetta:
        cmd.extend(["arch", "-x86_64"])
    cmd.append(str(binary))
    cmd.extend(extra_args)
    return cmd


def run_step(
    label: str,
    cmd: list[str],
    env: dict[str, str],
    timeout: int = 120,
) -> subprocess.CompletedProcess[str]:
    print(f"[smoke] {label}: {' '.join(cmd)}")
    proc = subprocess.run(
        cmd,
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    if proc.returncode != 0:
        print(f"ERROR: smoke step '{label}' exited with code {proc.returncode}", file=sys.stderr)
        if proc.stdout.strip():
            print(f"--- stdout ---\n{proc.stdout}", file=sys.stderr)
        if proc.stderr.strip():
            print(f"--- stderr ---\n{proc.stderr}", file=sys.stderr)
        raise SystemExit(1)
    return proc


def main() -> int:
    parser = argparse.ArgumentParser(description="Packaged headless smoke test for radar-desktop")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--bin", type=Path, help="Path to packaged radar-desktop executable")
    group.add_argument("--appimage", type=Path, help="Path to packaged .AppImage")
    group.add_argument("--macos-app", type=Path, help="Path to packaged Radar.app bundle")
    parser.add_argument("--expected-version", required=True, help="Expected SemVer version (without v)")
    parser.add_argument("--expected-channel", default="", help="Expected compiled channel (stable or beta)")
    parser.add_argument("--smoke-db", type=Path, required=True, help="Seeded temporary SQLite database path")
    parser.add_argument("--expected-title", default=DEFAULT_EXPECTED_TITLE, help="Job title expected in tree JSON")
    parser.add_argument("--rosetta", action="store_true", help="Invoke macOS x86_64 binary via `arch -x86_64`")
    parser.add_argument("--out-dir", type=Path, default=None, help="Optional directory to retain smoke.json")
    args = parser.parse_args()

    is_appimage = args.appimage is not None
    if args.appimage is not None:
        binary = args.appimage.resolve()
    elif args.macos_app is not None:
        binary = (args.macos_app / "Contents" / "MacOS" / "radar-desktop").resolve()
    else:
        binary = args.bin.resolve()

    if not binary.is_file():
        print(f"ERROR: packaged executable not found: {binary}", file=sys.stderr)
        return 1
    if not args.smoke_db.is_file():
        print(f"ERROR: seeded smoke database not found: {args.smoke_db}", file=sys.stderr)
        return 1

    expected_channel = args.expected_channel.strip() or ("beta" if "-" in args.expected_version else "stable")
    expected_banner = f"radar-desktop {args.expected_version} ({expected_channel})"

    with tempfile.TemporaryDirectory(prefix="radar-smoke-") as tmp_str:
        tmp = Path(tmp_str)
        db_copy = tmp / "desktop.db"
        shutil.copy2(args.smoke_db, db_copy)

        out_dir = args.out_dir.resolve() if args.out_dir else tmp / "out"
        out_dir.mkdir(parents=True, exist_ok=True)
        tree_path = out_dir / "smoke.json"

        env = os.environ.copy()
        env["RUNE_DIRS_ROOT"] = str(tmp / "dirs")
        env["RADAR_DB_PATH"] = str(db_copy)
        env["RUST_BACKTRACE"] = "1"
        if is_appimage:
            env["APPIMAGE_EXTRACT_AND_RUN"] = "1"

        # 1. Verify --version banner (required by rune-update pre-swap probe).
        ver_proc = run_step("version-banner", build_cmd(binary, args.rosetta, ["--version"]), env)
        actual_banner = ver_proc.stdout.strip()
        if actual_banner != expected_banner:
            print(
                f"ERROR: --version banner mismatch: got {actual_banner!r}, expected {expected_banner!r}",
                file=sys.stderr,
            )
            return 1
        print(f"[smoke] version banner OK: {actual_banner}")

        # 2. Verify --stage-warm exits cleanly.
        run_step("stage-warm", build_cmd(binary, args.rosetta, ["--stage-warm"]), env)

        # 3. Boot headlessly against the seeded temporary SQLite DB and verify rendered UI tree.
        run_step(
            "headless-db-smoke",
            build_cmd(
                binary,
                args.rosetta,
                [
                    "--smoke-check",
                    "--tree",
                    str(tree_path),
                ],
            ),
            env,
        )

        if not tree_path.is_file():
            print(f"ERROR: smoke element tree JSON missing: {tree_path}", file=sys.stderr)
            return 1
        raw_tree = tree_path.read_text(encoding="utf-8")
        tree = json.loads(raw_tree)
        warnings = tree.get("warnings") or []
        if warnings:
            print(f"ERROR: smoke render reported layout/tree warnings: {warnings}", file=sys.stderr)
            return 1
        jobs_loaded = int(tree.get("jobs_loaded") or 0)
        if jobs_loaded < 1:
            print(f"ERROR: expected >= 1 job loaded from seeded smoke DB, got {jobs_loaded}", file=sys.stderr)
            return 1
        elements = tree.get("elements") or []
        if not elements:
            print("ERROR: smoke element tree has zero rendered elements", file=sys.stderr)
            return 1
        if args.expected_title not in raw_tree:
            print(
                f"ERROR: seeded DB job title {args.expected_title!r} not found in rendered UI tree",
                file=sys.stderr,
            )
            return 1

        print(
            f"OK: packaged smoke test passed ({binary.name}, jobs_loaded={jobs_loaded}, "
            f"elements={len(elements)}, warnings=0, seeded_title=found)"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
