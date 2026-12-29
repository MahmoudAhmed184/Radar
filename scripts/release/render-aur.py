#!/usr/bin/env python3
"""Render AUR PKGBUILD and .SRCINFO for radar-desktop-bin from deploy/packaging/aur/PKGBUILD.tmpl."""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path


def validate_sha256(val: str, label: str) -> str:
    clean = val.strip().lower()
    if not re.fullmatch(r"[0-9a-f]{64}", clean):
        raise ValueError(f"{label} must be 64 hex characters, got {val!r}")
    return clean


def render_srcinfo(pkgver: str, sha_x64: str, sha_arm64: str) -> str:
    return f"""pkgbase = radar-desktop-bin
\tpkgdesc = Native freelance job monitor desktop client for Arabic marketplaces (Mostaql, Khamsat, Nafezly, Kafiil)
\tpkgver = {pkgver}
\tpkgrel = 1
\turl = https://github.com/MahmoudAhmed184/Radar
\tarch = x86_64
\tarch = aarch64
\tlicense = LicenseRef-proprietary
\tdepends = glibc
\tdepends = libxkbcommon
\tdepends = libxkbcommon-x11
\tdepends = wayland
\tdepends = vulkan-icd-loader
\tdepends = dbus
\tdepends = hicolor-icon-theme
\toptdepends = libsecret: OS keyring storage for API keys and proxy credentials
\toptdepends = vulkan-driver: hardware-accelerated GPU rendering
\tprovides = radar-desktop
\tconflicts = radar-desktop
\tsource_x86_64 = radar-desktop-v{pkgver}-linux-x86_64.tar.gz::https://github.com/MahmoudAhmed184/Radar/releases/download/v{pkgver}/radar-desktop-linux-x86_64.tar.gz
\tsha256sums_x86_64 = {sha_x64}
\tsource_aarch64 = radar-desktop-v{pkgver}-linux-aarch64.tar.gz::https://github.com/MahmoudAhmed184/Radar/releases/download/v{pkgver}/radar-desktop-linux-aarch64.tar.gz
\tsha256sums_aarch64 = {sha_arm64}

pkgname = radar-desktop-bin
"""


def main() -> int:
    parser = argparse.ArgumentParser(description="Render AUR PKGBUILD and .SRCINFO")
    parser.add_argument("--template", type=Path, default=Path("deploy/packaging/aur/PKGBUILD.tmpl"))
    parser.add_argument("--version", required=True, help="Stable X.Y.Z version (without v)")
    parser.add_argument("--sha256-x86-64", required=True)
    parser.add_argument("--sha256-aarch64", required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    args = parser.parse_args()

    if not re.fullmatch(r"\d+\.\d+\.\d+", args.version):
        print(f"ERROR: AUR package requires stable X.Y.Z version, got {args.version!r}", file=sys.stderr)
        return 1

    sha_x64 = validate_sha256(args.sha256_x86_64, "sha256-x86-64")
    sha_arm64 = validate_sha256(args.sha256_aarch64, "sha256-aarch64")

    tmpl = args.template.read_text(encoding="utf-8")
    pkgbuild = (
        tmpl.replace("__PKGVER__", args.version)
        .replace("__SHA256_X86_64__", sha_x64)
        .replace("__SHA256_AARCH64__", sha_arm64)
    )
    if "__PKGVER__" in pkgbuild or "__SHA256_" in pkgbuild:
        print("ERROR: unreplaced placeholder left in rendered PKGBUILD", file=sys.stderr)
        return 1

    args.out_dir.mkdir(parents=True, exist_ok=True)
    pkgbuild_path = args.out_dir / "PKGBUILD"
    srcinfo_path = args.out_dir / ".SRCINFO"
    pkgbuild_path.write_text(pkgbuild, encoding="utf-8")
    srcinfo_path.write_text(render_srcinfo(args.version, sha_x64, sha_arm64), encoding="utf-8")

    subprocess.run(["bash", "-n", str(pkgbuild_path)], check=True)
    print(f"OK: rendered and syntax-checked {pkgbuild_path} and {srcinfo_path} for v{args.version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
