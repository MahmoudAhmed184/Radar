#!/usr/bin/env python3
"""Publish signed release metadata to services/update (POST /api/publish) via GitHub Actions OIDC (#108)."""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path


def fetch_github_oidc_jwt(audience: str) -> str:
    req_url = os.environ.get("ACTIONS_ID_TOKEN_REQUEST_URL", "").strip()
    req_token = os.environ.get("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "").strip()
    if not req_url or not req_token:
        raise RuntimeError(
            "ACTIONS_ID_TOKEN_REQUEST_URL / ACTIONS_ID_TOKEN_REQUEST_TOKEN missing "
            "(ensure job declares `permissions: { id-token: write }`)"
        )
    sep = "&" if "?" in req_url else "?"
    full_url = f"{req_url}{sep}audience={urllib.parse.quote(audience, safe='')}"
    req = urllib.request.Request(
        full_url,
        headers={
            "Authorization": f"bearer {req_token}",
            "Accept": "application/json",
        },
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        data = json.loads(resp.read().decode("utf-8"))
    jwt = str(data.get("value") or "").strip()
    if not jwt:
        raise RuntimeError("GitHub Actions OIDC endpoint returned empty JWT value")
    return jwt


def main() -> int:
    parser = argparse.ArgumentParser(description="Publish signed release metadata via GitHub OIDC")
    parser.add_argument("--service-url", required=True, help="Base URL of Radar update service (e.g. https://updates.radar.dev)")
    parser.add_argument("--audience", default="", help="OIDC audience (defaults to --service-url)")
    parser.add_argument("--payload", type=Path, required=True, help="Path to publish-payload.json")
    parser.add_argument("--token-override", default="", help="Optional pre-minted OIDC JWT (for local tests)")
    parser.add_argument("--retries", type=int, default=3)
    args = parser.parse_args()

    base_url = args.service_url.strip().rstrip("/")
    audience = args.audience.strip() or base_url
    payload_bytes = args.payload.read_bytes()
    payload_doc = json.loads(payload_bytes.decode("utf-8"))
    channel = str(payload_doc["channel"])
    version = str(payload_doc["version"])
    sequence = int(payload_doc["sequence"])

    jwt = args.token_override.strip() or fetch_github_oidc_jwt(audience)
    publish_url = f"{base_url}/api/publish"

    last_err: str | None = None
    for attempt in range(1, args.retries + 1):
        req = urllib.request.Request(
            publish_url,
            data=payload_bytes,
            method="POST",
            headers={
                "Authorization": f"Bearer {jwt}",
                "Content-Type": "application/json; charset=utf-8",
                "Accept": "application/json",
                "User-Agent": "radar-release-publisher",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                body = resp.read().decode("utf-8")
                if resp.status not in (200, 201):
                    raise RuntimeError(f"Unexpected HTTP {resp.status}: {body}")
                print(f"OK: POST {publish_url} -> HTTP {resp.status}: {body}")
                break
        except urllib.error.HTTPError as exc:
            err_body = exc.read().decode("utf-8", errors="replace")
            last_err = f"HTTP {exc.code}: {err_body}"
            if exc.code >= 500 and attempt < args.retries:
                print(f"WARN: publish attempt {attempt} got {last_err}; retrying...")
                time.sleep(2 * attempt)
                continue
            print(f"ERROR: update service rejected publish: {last_err}", file=sys.stderr)
            return 1
        except Exception as exc:
            last_err = str(exc)
            if attempt < args.retries:
                print(f"WARN: publish attempt {attempt} failed ({last_err}); retrying...")
                time.sleep(2 * attempt)
                continue
            print(f"ERROR: failed to reach {publish_url}: {last_err}", file=sys.stderr)
            return 1

    # Post-publish readback check against GET /v1/:channel/latest.json
    verify_url = f"{base_url}/v1/{channel}/latest.json"
    req = urllib.request.Request(verify_url, headers={"Accept": "application/json", "User-Agent": "radar-release-publisher"})
    with urllib.request.urlopen(req, timeout=30) as resp:
        served = json.loads(resp.read().decode("utf-8"))
    if served.get("sequence") != sequence or (served.get("release") or {}).get("version") != version:
        print(
            f"ERROR: readback mismatch at {verify_url}: expected v{version} seq={sequence}, "
            f"got v{(served.get('release') or {}).get('version')} seq={served.get('sequence')}",
            file=sys.stderr,
        )
        return 1

    print(f"OK: verified live manifest at {verify_url} (v{version}, sequence={sequence})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
