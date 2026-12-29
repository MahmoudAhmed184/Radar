#!/usr/bin/env python3
"""Generate verified rnpatch-v1 binary delta patches against up to 4 prior releases (#108).

Uses `radar-release-tool delta` (backed by `rune-update` `fast-diff`), discarding any patch at or
above 75% of the signed target archive size and verifying `to_sha256` against the signed target
archive plus full round-trip `apply_patch` tree equivalence.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
import urllib.request
from pathlib import Path

DELTA_TARGETS: list[tuple[str, str, str]] = [
    ("linux-x64-zst", "linux-unpacked", "radar-desktop-linux-x86_64.tar.zst"),
    ("linux-arm64-zst", "linux-unpacked", "radar-desktop-linux-aarch64.tar.zst"),
    ("linux-x64-appimage", "linux-appimage", "radar-desktop-linux-x86_64.AppImage"),
    ("linux-arm64-appimage", "linux-appimage", "radar-desktop-linux-aarch64.AppImage"),
    ("macos-arm64-zst", "macos-app", "radar-desktop-macos-aarch64.tar.zst"),
    ("macos-x64-zst", "macos-app", "radar-desktop-macos-x86_64.tar.zst"),
    ("windows-x64-zst", "windows-dir", "radar-desktop-windows-x86_64.tar.zst"),
    ("windows-arm64-zst", "windows-dir", "radar-desktop-windows-aarch64.tar.zst"),
]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while chunk := fh.read(256 * 1024):
            h.update(chunk)
    return h.hexdigest()


def sanitize_tag(tag: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]+", "-", tag.strip())


def fetch_prior_releases_github(
    repo: str,
    current_tag: str,
    feed_channel: str,
    max_prior: int,
) -> list[dict[str, object]]:
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    url = f"https://api.github.com/repos/{repo}/releases?per_page=30"
    headers = {
        "Accept": "application/vnd.github+json",
        "User-Agent": "radar-release-delta-generator",
    }
    if token:
        headers["Authorization"] = f"Bearer {token}"

    req = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            releases = json.loads(resp.read().decode("utf-8"))
    except Exception as exc:
        print(f"WARN: failed to query prior GitHub releases ({exc}); skipping delta generation")
        return []

    selected: list[dict[str, object]] = []
    for rel in releases:
        if not isinstance(rel, dict):
            continue
        if rel.get("draft"):
            continue
        tag = str(rel.get("tag_name") or "")
        if not tag or tag == current_tag:
            continue
        if feed_channel == "stable" and rel.get("prerelease"):
            continue
        assets = {
            str(a.get("name")): str(a.get("browser_download_url"))
            for a in (rel.get("assets") or [])
            if isinstance(a, dict) and a.get("name") and a.get("browser_download_url")
        }
        if not any(fname in assets for _, _, fname in DELTA_TARGETS):
            continue
        selected.append({"tag": tag, "version": tag.lstrip("v"), "assets": assets})
        if len(selected) >= max_prior:
            break
    return selected


def download_file(url: str, dest: Path) -> bool:
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    headers = {"User-Agent": "radar-release-delta-generator"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=180) as resp, dest.open("wb") as out:
            while chunk := resp.read(256 * 1024):
                out.write(chunk)
        return True
    except Exception as exc:
        print(f"WARN: failed to download prior asset {url}: {exc}")
        return False


def parse_sha256sums(text: str) -> dict[str, str]:
    out: dict[str, str] = {}
    for line in text.splitlines():
        parts = line.strip().split()
        if len(parts) >= 2 and re.fullmatch(r"[0-9a-fA-F]{64}", parts[0]):
            out[parts[1].lstrip("*")] = parts[0].lower()
    return out


def discover_local_priors(prior_dir: Path, max_prior: int) -> list[dict[str, object]]:
    priors: list[dict[str, object]] = []
    for sub in sorted((p for p in prior_dir.iterdir() if p.is_dir()), reverse=True):
        tag = sub.name
        assets = {p.name: str(p) for p in sub.iterdir() if p.is_file()}
        if any(fname in assets for _, _, fname in DELTA_TARGETS):
            priors.append({"tag": tag, "version": tag.lstrip("v"), "local_assets": assets})
        if len(priors) >= max_prior:
            break
    return priors


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate verified rnpatch-v1 delta patches")
    parser.add_argument("--assets-dir", type=Path, required=True, help="Directory containing signed target assets")
    parser.add_argument("--out-dir", type=Path, required=True, help="Output directory for kept .rnpatch files")
    parser.add_argument("--manifest-out", type=Path, required=True, help="Output JSON manifest describing kept patches")
    parser.add_argument("--release-tool", type=Path, required=True, help="Path to radar-release-tool binary")
    parser.add_argument("--repo", default="MahmoudAhmed184/Radar", help="GitHub owner/repo")
    parser.add_argument("--current-tag", required=True, help="Current release tag (e.g. v0.7.0)")
    parser.add_argument("--feed-channel", default="stable", choices=["stable", "beta"])
    parser.add_argument("--max-prior", type=int, default=4, help="Maximum prior releases to diff against (default: 4)")
    parser.add_argument("--max-ratio-percent", type=int, default=75, help="Discard patches >= N% of full archive")
    parser.add_argument("--zstd-level", type=int, default=19, help="Zstd compression level (1..22)")
    parser.add_argument("--prior-dir", type=Path, default=None, help="Optional local prior releases dir for offline tests")
    args = parser.parse_args()

    args.out_dir.mkdir(parents=True, exist_ok=True)
    args.manifest_out.parent.mkdir(parents=True, exist_ok=True)

    priors = (
        discover_local_priors(args.prior_dir, args.max_prior)
        if args.prior_dir is not None
        else fetch_prior_releases_github(args.repo, args.current_tag, args.feed_channel, args.max_prior)
    )
    print(f"Found {len(priors)} prior release(s) eligible for delta patching")

    kept_patches: list[dict[str, object]] = []
    discarded_patches: list[dict[str, object]] = []
    seen_edges: set[tuple[str, str]] = set()

    with tempfile.TemporaryDirectory(prefix="radar-deltas-") as tmp_str:
        tmp = Path(tmp_str)
        for prior in priors:
            prior_tag = str(prior["tag"])
            prior_ver = str(prior["version"])
            prior_slug = sanitize_tag(prior_tag)
            prior_sums: dict[str, str] = {}

            if "assets" in prior:
                remote_assets = prior["assets"]
                assert isinstance(remote_assets, dict)
                if "SHA256SUMS.txt" in remote_assets:
                    sums_path = tmp / f"{prior_slug}-SHA256SUMS.txt"
                    if download_file(str(remote_assets["SHA256SUMS.txt"]), sums_path):
                        prior_sums = parse_sha256sums(sums_path.read_text(encoding="utf-8", errors="replace"))

            for target_key, kind, filename in DELTA_TARGETS:
                target_path = args.assets_dir / filename
                if not target_path.is_file():
                    continue
                target_sha = sha256_file(target_path)

                if "local_assets" in prior:
                    local_assets = prior["local_assets"]
                    assert isinstance(local_assets, dict)
                    if filename not in local_assets:
                        continue
                    old_path = Path(str(local_assets[filename]))
                else:
                    remote_assets = prior["assets"]
                    assert isinstance(remote_assets, dict)
                    if filename not in remote_assets:
                        continue
                    old_path = tmp / prior_slug / filename
                    old_path.parent.mkdir(parents=True, exist_ok=True)
                    if not download_file(str(remote_assets[filename]), old_path):
                        continue
                    if filename in prior_sums:
                        got_sha = sha256_file(old_path)
                        if got_sha != prior_sums[filename]:
                            print(
                                f"WARN: prior {prior_tag}/{filename} failed SHA256SUMS check "
                                f"({got_sha} != {prior_sums[filename]}); skipping"
                            )
                            continue

                old_sha = sha256_file(old_path)
                if (target_key, old_sha) in seen_edges:
                    continue
                seen_edges.add((target_key, old_sha))

                patch_name = f"radar-desktop-{target_key}-from-{prior_slug}.rnpatch"
                patch_path = args.out_dir / patch_name
                cmd = [
                    str(args.release_tool),
                    "delta",
                    "--kind",
                    kind,
                    "--old",
                    str(old_path),
                    "--new",
                    str(target_path),
                    "--out",
                    str(patch_path),
                    "--target-sha256",
                    target_sha,
                    "--max-ratio-percent",
                    str(args.max_ratio_percent),
                    "--level",
                    str(args.zstd_level),
                ]
                proc = subprocess.run(cmd, capture_output=True, text=True)
                if proc.returncode != 0:
                    print(
                        f"WARN: delta generation failed for {target_key} from {prior_tag}: {proc.stderr.strip()}"
                    )
                    if patch_path.exists():
                        patch_path.unlink()
                    continue

                info = json.loads(proc.stdout)
                if info.get("kept"):
                    kept_patches.append(
                        {
                            "target_key": target_key,
                            "format": "rnpatch-v1",
                            "from_tag": prior_tag,
                            "from_version": prior_ver,
                            "from_sha256": info["from_sha256"],
                            "to_sha256": info["to_sha256"],
                            "file": patch_name,
                            "bytes": info["patch_bytes"],
                            "target_bytes": info["target_bytes"],
                            "ratio": info["ratio"],
                            "sha256": info["patch_sha256"],
                        }
                    )
                    print(
                        f"KEPT delta {patch_name}: {info['patch_bytes']}B / {info['target_bytes']}B "
                        f"({info['ratio'] * 100:.1f}%)"
                    )
                else:
                    discarded_patches.append(
                        {
                            "target_key": target_key,
                            "from_tag": prior_tag,
                            "reason": info.get("reason"),
                            "ratio": info.get("ratio"),
                        }
                    )
                    print(
                        f"DISCARDED delta {target_key} from {prior_tag}: {info.get('reason')} "
                        f"({info.get('ratio', 0.0) * 100:.1f}%)"
                    )

    manifest = {
        "schema": 1,
        "current_tag": args.current_tag,
        "max_prior": args.max_prior,
        "max_ratio_percent": args.max_ratio_percent,
        "patches": kept_patches,
        "discarded": discarded_patches,
    }
    args.manifest_out.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"Delta summary: {len(kept_patches)} kept, {len(discarded_patches)} discarded")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
