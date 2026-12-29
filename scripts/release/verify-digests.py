#!/usr/bin/env python3
"""Emit and strictly verify SHA-256 artifact digests across build -> sign -> publish jobs (#108)."""

from __future__ import annotations

import argparse
import fnmatch
import hashlib
import json
import sys
from pathlib import Path


def sha256_file(path: Path) -> tuple[int, str]:
    h = hashlib.sha256()
    total = 0
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(256 * 1024)
            if not chunk:
                break
            h.update(chunk)
            total += len(chunk)
    return total, h.hexdigest()


def cmd_emit(args: argparse.Namespace) -> int:
    root = args.dir.resolve()
    if not root.is_dir():
        print(f"ERROR: directory not found: {root}", file=sys.stderr)
        return 1

    files: dict[str, dict[str, object]] = {}
    for path in sorted(p for p in root.rglob("*") if p.is_file()):
        rel = path.relative_to(root).as_posix()
        if any(fnmatch.fnmatch(rel, pat) or fnmatch.fnmatch(path.name, pat) for pat in args.exclude):
            continue
        size, digest = sha256_file(path)
        files[rel] = {"sha256": digest, "bytes": size}
        if args.write_sidecars:
            sidecar = path.with_name(f"{path.name}.sha256")
            sidecar.write_text(f"{digest}  {path.name}\n", encoding="utf-8")

    payload = {"schema": 1, "files": files}
    rendered = json.dumps(payload, separators=(",", ":"), sort_keys=True)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    if args.github_output:
        with args.github_output.open("a", encoding="utf-8") as fh:
            fh.write(f"{args.output_key}={rendered}\n")
    print(f"Emitted SHA-256 digests for {len(files)} file(s) in {root}")
    return 0


def load_digest_spec(spec: str) -> dict[str, dict[str, object]]:
    stripped = spec.strip()
    if not stripped:
        return {}
    if stripped.startswith("{"):
        doc = json.loads(stripped)
    else:
        doc = json.loads(Path(stripped).read_text(encoding="utf-8"))
    files = doc.get("files") if isinstance(doc, dict) and "files" in doc else doc
    if not isinstance(files, dict):
        raise ValueError(f"Invalid digest manifest format: {spec[:120]}")
    out: dict[str, dict[str, object]] = {}
    for name, meta in files.items():
        if isinstance(meta, str):
            out[name] = {"sha256": meta.lower()}
        elif isinstance(meta, dict) and isinstance(meta.get("sha256"), str):
            out[name] = {
                "sha256": meta["sha256"].lower(),
                **({"bytes": int(meta["bytes"])} if "bytes" in meta else {}),
            }
        else:
            raise ValueError(f"Invalid digest entry for '{name}'")
    return out


def cmd_verify(args: argparse.Namespace) -> int:
    root = args.dir.resolve()
    if not root.is_dir():
        print(f"ERROR: directory not found: {root}", file=sys.stderr)
        return 1

    expected: dict[str, dict[str, object]] = {}
    for raw in args.require_digests:
        entries = load_digest_spec(raw)
        for name, meta in entries.items():
            if name in expected and expected[name]["sha256"] != meta["sha256"]:
                print(
                    f"ERROR: conflicting digest declarations for '{name}': "
                    f"{expected[name]['sha256']} vs {meta['sha256']}",
                    file=sys.stderr,
                )
                return 1
            expected[name] = meta

    if not expected and not args.allow_empty:
        print("ERROR: --require-digests resolved to an empty file set", file=sys.stderr)
        return 1

    failed = False
    for rel, meta in sorted(expected.items()):
        path = root / rel
        if not path.is_file():
            print(f"ERROR: required artifact missing: {rel}", file=sys.stderr)
            failed = True
            continue
        actual_size, actual_sha = sha256_file(path)
        exp_sha = str(meta["sha256"]).lower()
        if actual_sha != exp_sha:
            print(
                f"ERROR: SHA-256 mismatch for {rel}: expected {exp_sha}, got {actual_sha}",
                file=sys.stderr,
            )
            failed = True
            continue
        if "bytes" in meta and actual_size != int(meta["bytes"]):
            print(
                f"ERROR: byte size mismatch for {rel}: expected {meta['bytes']}, got {actual_size}",
                file=sys.stderr,
            )
            failed = True
            continue
        print(f"OK: {rel} ({actual_size}B, sha256:{actual_sha[:12]})")

    if not args.allow_extra:
        actual_files = {
            p.relative_to(root).as_posix()
            for p in root.rglob("*")
            if p.is_file()
            and not any(fnmatch.fnmatch(p.relative_to(root).as_posix(), pat) or fnmatch.fnmatch(p.name, pat) for pat in args.ignore)
        }
        extras = sorted(actual_files - set(expected.keys()))
        if extras:
            print(f"ERROR: unexpected unverified files in {root}: {extras}", file=sys.stderr)
            failed = True

    if failed:
        return 1
    print(f"Verified {len(expected)} artifact(s) against --require-digests")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Emit and verify SHA-256 artifact digest manifests")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_emit = sub.add_parser("emit", help="Hash files in a directory and emit digests.json")
    p_emit.add_argument("--dir", type=Path, required=True)
    p_emit.add_argument("--out", type=Path, default=None)
    p_emit.add_argument("--exclude", action="append", default=["*.sha256", "digests.json"])
    p_emit.add_argument("--write-sidecars", action="store_true")
    p_emit.add_argument("--github-output", type=Path, default=None)
    p_emit.add_argument("--output-key", default="digests_json")
    p_emit.set_defaults(func=cmd_emit)

    p_ver = sub.add_parser("verify", help="Strictly verify files against trusted --require-digests")
    p_ver.add_argument("--dir", type=Path, required=True)
    p_ver.add_argument("--require-digests", action="append", required=True)
    p_ver.add_argument("--ignore", action="append", default=["*.sha256", "digests.json"])
    p_ver.add_argument("--allow-extra", action="store_true")
    p_ver.add_argument("--allow-empty", action="store_true")
    p_ver.set_defaults(func=cmd_verify)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
