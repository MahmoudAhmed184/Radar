# Radar Update Metadata Service (`services/update`)

Lightweight Cloudflare Worker backed by D1 serving Ed25519-signed `rune-update` `schema: 1` JSON manifests for `radar-desktop`, plus a static `latest.json` generator for zero-rate-limit GitHub Releases fallback (`releases/latest/download/latest.json`).

## Endpoints

| Method | Route | Auth | Purpose |
| --- | --- | --- | --- |
| `GET`, `HEAD` | `/v1/:channel/:target/:arch/latest.json` | Public | Signed `schema: 1` manifest filtered to `(channel, target, arch)` with short-TTL in-memory caching, `ETag`/`304`, and `503` + `Retry-After` on D1 outages |
| `GET`, `HEAD` | `/v1/:channel/latest.json` | Public | Signed `schema: 1` manifest containing all targets for `:channel` |
| `GET`, `HEAD` | `/latest.json` | Public | Alias for `/v1/stable/latest.json` |
| `GET`, `HEAD` | `/health` | Public | Health check |
| `POST` | `/api/publish` | GitHub Actions OIDC RS256 JWT | Publishes signed release metadata from release CI without long-lived admin tokens |
| `POST` | `/admin/activate` | `ADMIN_TOKEN` bearer | Instantly activates or rolls back a stored release without rebuilding binaries |
| `POST` | `/admin/minimum` | `ADMIN_TOKEN` bearer | Sets or clears `minimum_version` enforcement (`required: true`) on a channel |
| `POST` | `/admin/rollout` | `ADMIN_TOKEN` bearer | Adjusts phased `rollout_percent` (`0..=100`) on a channel |

## Privacy & Zero-Telemetry Guarantee

Manifest handlers inspect only `request.method`, `url.pathname`, and `If-None-Match`. No client IP addresses (`CF-Connecting-IP`, `X-Forwarded-For`, `X-Real-IP`), `User-Agent` headers, cookies, or device identifiers are read, stored in D1, or written to logs.

## Local Verification

```sh
cd services/update
pnpm install
pnpm run typecheck
pnpm test
```

## Static Manifest Generator (GitHub Releases Fallback)

```sh
RADAR_UPDATE_SIGNING_SEED="<64-hex-or-base64-32-byte-seed>" \
  node services/update/scripts/generate-manifest.mjs \
  --input release-spec.json \
  --output latest.json
```

Upload `latest.json` alongside `.tar.zst` / `.AppImage` / `rnpatch-v1` release assets on GitHub Releases so `radar-desktop` automatically falls back to `https://github.com/MahmoudAhmed184/Radar/releases/latest/download/latest.json` when no update server URL is set or the update service is unreachable.

## Cloudflare Deployment

```sh
wrangler d1 create radar-updates
# Update database_id in wrangler.toml
wrangler d1 migrations apply radar-updates --remote
wrangler secret put ADMIN_TOKEN
wrangler deploy
```
