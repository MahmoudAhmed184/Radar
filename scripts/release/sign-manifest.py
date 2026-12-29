#!/usr/bin/env python3
"""Verify release asset inventory and sign schema:1 latest.json using `rune-update-sign` (#108).

Also emits `publish-payload.json` formatted for `services/update` `POST /api/publish`.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while chunk := fh.read(256 * 1024):
            h.update(chunk)
    return h.hexdigest()


def normalize_seed_to_base64(raw: str) -> str:
    trimmed = raw.strip()
    if re.fullmatch(r"[0-9a-fA-F]{64}", trimmed):
        raw_bytes = bytes.fromhex(trimmed)
    else:
        raw_bytes = base64.b64decode(trimmed, validate=True)
    if len(raw_bytes) != 32:
        raise ValueError(f"Ed25519 signing seed must be 32 bytes, got {len(raw_bytes)}")
    return base64.b64encode(raw_bytes).decode("ascii")


def expected_asset_inventory(tag: str, version: str, deb_version: str, rpm_filename_x64: str, rpm_filename_arm64: str) -> list[str]:
    return [
        # Linux x86_64
        "radar-desktop-linux-x86_64.AppImage",
        "radar-desktop-linux-x86_64.AppImage.zsync",
        f"radar-desktop_{deb_version}_amd64.deb",
        rpm_filename_x64,
        "radar-desktop-linux-x86_64.tar.gz",
        "radar-desktop-linux-x86_64.tar.zst",
        # Linux aarch64
        "radar-desktop-linux-aarch64.AppImage",
        "radar-desktop-linux-aarch64.AppImage.zsync",
        f"radar-desktop_{deb_version}_arm64.deb",
        rpm_filename_arm64,
        "radar-desktop-linux-aarch64.tar.gz",
        "radar-desktop-linux-aarch64.tar.zst",
        # macOS aarch64
        "radar-desktop-macos-aarch64.dmg",
        "radar-desktop-macos-aarch64.app.zip",
        "radar-desktop-macos-aarch64.tar.zst",
        # macOS x86_64
        "radar-desktop-macos-x86_64.dmg",
        "radar-desktop-macos-x86_64.app.zip",
        "radar-desktop-macos-x86_64.tar.zst",
        # Windows x86_64
        "radar-desktop-windows-x86_64-setup.exe",
        "radar-desktop-windows-x86_64.zip",
        "radar-desktop-windows-x86_64.tar.zst",
        # Windows aarch64
        "radar-desktop-windows-aarch64-setup.exe",
        "radar-desktop-windows-aarch64.zip",
        "radar-desktop-windows-aarch64.tar.zst",
        # Headless radar-server Linux x86_64 & aarch64
        f"radar-server-{tag}-x86_64-unknown-linux-gnu.tar.gz",
        f"radar-server-{tag}-aarch64-unknown-linux-gnu.tar.gz",
        # Companion browser extension archives
        f"radar-extension-{tag}-chrome-mv3.zip",
        f"radar-extension-{tag}-firefox-mv3.zip",
        f"radar-extension-{tag}-firefox-sources.zip",
    ]


def semver_to_deb_version(version: str) -> str:
    no_build = version.split("+", 1)[0].strip()
    if "-" in no_build:
        core, pre = no_build.split("-", 1)
        return f"{core}~{pre.replace('-', '.')}"
    return no_build


def find_single_glob(directory: Path, pattern: str) -> Path:
    matches = sorted(directory.glob(pattern))
    if len(matches) != 1:
        raise FileNotFoundError(f"Expected exactly 1 file matching '{pattern}' in {directory}, found {[m.name for m in matches]}")
    return matches[0]


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify release assets and sign latest.json with rune-update-sign")
    parser.add_argument("--assets-dir", type=Path, required=True)
    parser.add_argument("--sign-bin", type=Path, required=True, help="Path to rune-update-sign binary")
    parser.add_argument("--tag", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--channel", required=True, choices=["stable", "beta"])
    parser.add_argument("--sequence", type=int, required=True)
    parser.add_argument("--url-base", required=True, help="Base download URL (e.g. https://github.com/Owner/Repo/releases/download/vX.Y.Z)")
    parser.add_argument("--notes-file", type=Path, default=None)
    parser.add_argument("--deltas-manifest", type=Path, default=None)
    parser.add_argument("--manifest-out", type=Path, required=True)
    parser.add_argument("--publish-payload-out", type=Path, required=True)
    parser.add_argument("--key-env", default="RADAR_UPDATE_SIGNING_KEY")
    parser.add_argument("--rollout-percent", type=int, default=100)
    parser.add_argument("--skip-server-ext-check", action="store_true", help="Skip server/extension inventory checks (for focused local tests)")
    args = parser.parse_args()

    assets_dir = args.assets_dir.resolve()
    deb_ver = semver_to_deb_version(args.version)

    rpm_x64 = find_single_glob(assets_dir, "radar-desktop-*.x86_64.rpm")
    rpm_arm64 = find_single_glob(assets_dir, "radar-desktop-*.aarch64.rpm")

    expected = expected_asset_inventory(args.tag, args.version, deb_ver, rpm_x64.name, rpm_arm64.name)
    if args.skip_server_ext_check:
        expected = [f for f in expected if not f.startswith(("radar-server-", "radar-extension-"))]

    missing = [name for name in expected if not (assets_dir / name).is_file()]
    if missing:
        print(f"ERROR: refusing to sign manifest; missing expected release asset(s): {missing}", file=sys.stderr)
        return 1
    print(f"OK: all {len(expected)} expected release assets are present")

    raw_seed = os.environ.get(args.key_env, "").strip()
    if not raw_seed:
        print(f"ERROR: signing seed environment variable '{args.key_env}' is empty", file=sys.stderr)
        return 1
    seed_b64 = normalize_seed_to_base64(raw_seed)

    url_base = args.url_base.rstrip("/")
    deb_x64 = f"radar-desktop_{deb_ver}_amd64.deb"
    deb_arm64 = f"radar-desktop_{deb_ver}_arm64.deb"

    # Canonical target keys covering Linux (unpacked zst, AppImage, deb, rpm, tar.gz),
    # macOS (tar.zst primary, darwin-* app.zip fallback, macos/darwin dmg),
    # and Windows (tar.zst primary, zip fallback, setup exe, optional msix).
    target_pairs: list[tuple[str, str]] = [
        ("linux-x64-zst", "radar-desktop-linux-x86_64.tar.zst"),
        ("linux-x64-appimage", "radar-desktop-linux-x86_64.AppImage"),
        ("linux-x64-deb", deb_x64),
        ("linux-x64-rpm", rpm_x64.name),
        ("linux-x64-tar-gz", "radar-desktop-linux-x86_64.tar.gz"),
        ("linux-arm64-zst", "radar-desktop-linux-aarch64.tar.zst"),
        ("linux-arm64-appimage", "radar-desktop-linux-aarch64.AppImage"),
        ("linux-arm64-deb", deb_arm64),
        ("linux-arm64-rpm", rpm_arm64.name),
        ("linux-arm64-tar-gz", "radar-desktop-linux-aarch64.tar.gz"),
        ("macos-arm64-zst", "radar-desktop-macos-aarch64.tar.zst"),
        ("darwin-aarch64", "radar-desktop-macos-aarch64.app.zip"),
        ("macos-arm64-dmg", "radar-desktop-macos-aarch64.dmg"),
        ("darwin-aarch64-dmg", "radar-desktop-macos-aarch64.dmg"),
        ("macos-x64-zst", "radar-desktop-macos-x86_64.tar.zst"),
        ("darwin-x86_64", "radar-desktop-macos-x86_64.app.zip"),
        ("macos-x64-dmg", "radar-desktop-macos-x86_64.dmg"),
        ("darwin-x86_64-dmg", "radar-desktop-macos-x86_64.dmg"),
        ("windows-x64-zst", "radar-desktop-windows-x86_64.tar.zst"),
        ("windows-x86_64", "radar-desktop-windows-x86_64.zip"),
        ("windows-x86_64-setup", "radar-desktop-windows-x86_64-setup.exe"),
        ("windows-x64-setup", "radar-desktop-windows-x86_64-setup.exe"),
        ("windows-arm64-zst", "radar-desktop-windows-aarch64.tar.zst"),
        ("windows-aarch64", "radar-desktop-windows-aarch64.zip"),
        ("windows-aarch64-setup", "radar-desktop-windows-aarch64-setup.exe"),
        ("windows-arm64-setup", "radar-desktop-windows-aarch64-setup.exe"),
    ]

    for msix_key, msix_name in [
        ("windows-x86_64-msix", "radar-desktop-windows-x86_64.msix"),
        ("windows-aarch64-msix", "radar-desktop-windows-aarch64.msix"),
    ]:
        if (assets_dir / msix_name).is_file():
            target_pairs.append((msix_key, msix_name))

    target_sha_map: dict[str, str] = {}
    cmd: list[str] = [
        str(args.sign_bin),
        "manifest",
        "--app",
        "radar-desktop",
        "--artifact",
        "radar-desktop",
        "--channel",
        args.channel,
        "--version",
        args.version,
        "--sequence",
        str(args.sequence),
        "--rollout",
        str(args.rollout_percent),
        "--key-env",
        "RUNE_UPDATE_SIGN_SEED_B64",
        "--out",
        str(args.manifest_out),
    ]
    if args.notes_file and args.notes_file.is_file():
        cmd.extend(["--notes-file", str(args.notes_file)])

    for key, fname in target_pairs:
        fpath = assets_dir / fname
        target_sha_map[key] = sha256_file(fpath)
        cmd.extend(["--target", f"{key}={fpath}@{url_base}/{fname}"])

    attached_patches = 0
    if args.deltas_manifest and args.deltas_manifest.is_file():
        deltas_doc = json.loads(args.deltas_manifest.read_text(encoding="utf-8"))
        for patch in deltas_doc.get("patches") or []:
            tkey = str(patch["target_key"])
            fmt = str(patch["format"])
            from_sha = str(patch["from_sha256"]).lower()
            to_sha = str(patch["to_sha256"]).lower()
            pfile = str(patch["file"])
            ppath = assets_dir / pfile
            if tkey not in target_sha_map:
                raise ValueError(f"Delta patch references unknown target key '{tkey}'")
            if target_sha_map[tkey] != to_sha:
                raise ValueError(
                    f"Delta patch '{pfile}' to_sha256 ({to_sha}) does not match signed target '{tkey}' ({target_sha_map[tkey]})"
                )
            if not ppath.is_file():
                raise FileNotFoundError(f"Delta patch asset missing: {ppath}")
            cmd.extend(["--patch", f"{tkey}:{fmt}:{from_sha}={ppath}@{url_base}/{pfile}"])
            attached_patches += 1

    env = os.environ.copy()
    env["RUNE_UPDATE_SIGN_SEED_B64"] = seed_b64
    proc = subprocess.run(cmd, env=env, capture_output=True, text=True)
    if proc.returncode != 0:
        print(f"ERROR: rune-update-sign failed (code={proc.returncode}): {proc.stderr}", file=sys.stderr)
        return 1

    manifest = json.loads(args.manifest_out.read_text(encoding="utf-8"))
    assert manifest.get("schema") == 1, "manifest schema must be 1"
    assert manifest.get("app") == "radar-desktop"
    assert manifest.get("artifact") == "radar-desktop"
    assert manifest.get("channel") == args.channel
    assert manifest.get("sequence") == args.sequence
    rel = manifest.get("release") or {}
    assert rel.get("version") == args.version
    targets = rel.get("targets") or {}
    assert len(targets) == len(target_pairs), f"expected {len(target_pairs)} targets, got {len(targets)}"
    for tkey, desc in targets.items():
        assert isinstance(desc.get("signature"), str) and len(desc["signature"]) > 20, f"missing signature on {tkey}"
        for p in desc.get("patches") or []:
            assert isinstance(p.get("signature"), str) and len(p["signature"]) > 20, f"missing patch signature on {tkey}"

    publish_payload = {
        "channel": args.channel,
        "version": args.version,
        "sequence": args.sequence,
        "targets": targets,
        "activate": True,
        "rollout_percent": args.rollout_percent,
    }
    if rel.get("notes"):
        publish_payload["notes"] = rel["notes"]

    args.publish_payload_out.parent.mkdir(parents=True, exist_ok=True)
    args.publish_payload_out.write_text(json.dumps(publish_payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    print(
        f"OK: signed {args.manifest_out.name} (schema=1, channel={args.channel}, version={args.version}, "
        f"sequence={args.sequence}, targets={len(targets)}, patches={attached_patches})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
