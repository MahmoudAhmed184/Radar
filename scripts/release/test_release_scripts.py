#!/usr/bin/env python3
"""Unit and integration tests for scripts/release/* helpers (#108)."""

from __future__ import annotations

import http.server
import json
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = REPO_ROOT / "scripts" / "release"


class ReleaseScriptsTest(unittest.TestCase):
    def test_verify_digests_emit_and_strict_verify(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            d = tmp / "artifacts"
            d.mkdir()
            (d / "a.bin").write_bytes(b"hello radar release")
            (d / "b.bin").write_bytes(b"second artifact")

            digests_file = tmp / "digests.json"
            gh_out = tmp / "gh_output.txt"
            subprocess.run(
                [
                    sys.executable,
                    str(SCRIPTS_DIR / "verify-digests.py"),
                    "emit",
                    "--dir",
                    str(d),
                    "--out",
                    str(digests_file),
                    "--github-output",
                    str(gh_out),
                ],
                check=True,
            )

            line = gh_out.read_text(encoding="utf-8").strip()
            self.assertTrue(line.startswith("digests_json="))
            inline_json = line.split("=", 1)[1]

            # Valid verification passes
            subprocess.run(
                [
                    sys.executable,
                    str(SCRIPTS_DIR / "verify-digests.py"),
                    "verify",
                    "--dir",
                    str(d),
                    "--require-digests",
                    inline_json,
                ],
                check=True,
            )

            # Unexpected extra file must fail closed
            (d / "tampered.bin").write_bytes(b"unexpected")
            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPTS_DIR / "verify-digests.py"),
                    "verify",
                    "--dir",
                    str(d),
                    "--require-digests",
                    inline_json,
                ],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("unexpected unverified files", proc.stderr)
            (d / "tampered.bin").unlink()

            # Mutated byte must fail closed
            (d / "a.bin").write_bytes(b"hello radar CORRUPT")
            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPTS_DIR / "verify-digests.py"),
                    "verify",
                    "--dir",
                    str(d),
                    "--require-digests",
                    inline_json,
                ],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("SHA-256 mismatch", proc.stderr)

    def test_render_aur_generates_valid_pkgbuild_and_srcinfo(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            out_dir = Path(tmp_str) / "aur"
            sha_x64 = "a" * 64
            sha_arm64 = "b" * 64
            subprocess.run(
                [
                    sys.executable,
                    str(SCRIPTS_DIR / "render-aur.py"),
                    "--template",
                    str(REPO_ROOT / "deploy" / "packaging" / "aur" / "PKGBUILD.tmpl"),
                    "--version",
                    "0.7.0",
                    "--sha256-x86-64",
                    sha_x64,
                    "--sha256-aarch64",
                    sha_arm64,
                    "--out-dir",
                    str(out_dir),
                ],
                check=True,
            )
            pkgbuild = (out_dir / "PKGBUILD").read_text(encoding="utf-8")
            srcinfo = (out_dir / ".SRCINFO").read_text(encoding="utf-8")
            self.assertIn("pkgver=0.7.0", pkgbuild)
            self.assertIn(sha_x64, pkgbuild)
            self.assertIn(sha_arm64, pkgbuild)
            self.assertIn("pkgver = 0.7.0", srcinfo)
            self.assertIn(f"sha256sums_x86_64 = {sha_x64}", srcinfo)
            self.assertIn(f"sha256sums_aarch64 = {sha_arm64}", srcinfo)

            # Prerelease version must be rejected for AUR
            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPTS_DIR / "render-aur.py"),
                    "--template",
                    str(REPO_ROOT / "deploy" / "packaging" / "aur" / "PKGBUILD.tmpl"),
                    "--version",
                    "0.7.0-rc.1",
                    "--sha256-x86-64",
                    sha_x64,
                    "--sha256-aarch64",
                    sha_arm64,
                    "--out-dir",
                    str(out_dir),
                ],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0)

    def test_publish_update_service_posts_and_verifies_readback(self) -> None:
        received: dict[str, object] = {}

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(length).decode("utf-8"))
                received["path"] = self.path
                received["auth"] = self.headers.get("Authorization")
                received["body"] = body
                self.send_response(201)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"ok": True, "sequence": body["sequence"]}).encode("utf-8"))

            def do_GET(self) -> None:
                body = received["body"]
                assert isinstance(body, dict)
                manifest = {
                    "schema": 1,
                    "app": "radar-desktop",
                    "artifact": "radar-desktop",
                    "channel": body["channel"],
                    "sequence": body["sequence"],
                    "release": {"version": body["version"], "targets": body["targets"]},
                }
                raw = json.dumps(manifest).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def log_message(self, format: str, *args: object) -> None:
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with tempfile.TemporaryDirectory() as tmp_str:
                payload_path = Path(tmp_str) / "publish-payload.json"
                payload_path.write_text(
                    json.dumps(
                        {
                            "channel": "stable",
                            "version": "0.7.0",
                            "sequence": 42,
                            "targets": {
                                "linux-x64-zst": {
                                    "url": "https://example.com/a.tar.zst",
                                    "size": 100,
                                    "sha256": "c" * 64,
                                    "signature": "sig",
                                }
                            },
                            "activate": True,
                            "rollout_percent": 100,
                        }
                    ),
                    encoding="utf-8",
                )
                subprocess.run(
                    [
                        sys.executable,
                        str(SCRIPTS_DIR / "publish-update-service.py"),
                        "--service-url",
                        f"http://127.0.0.1:{port}",
                        "--payload",
                        str(payload_path),
                        "--token-override",
                        "test-oidc-jwt",
                    ],
                    check=True,
                )
                self.assertEqual(received["path"], "/api/publish")
                self.assertEqual(received["auth"], "Bearer test-oidc-jwt")
        finally:
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    unittest.main()
