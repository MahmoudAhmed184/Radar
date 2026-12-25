# Radar

Personal job monitor for four Arabic-region freelance marketplaces: Mostaql, Khamsat (community requests), Nafezly, and Kafiil.

Manually checking four sites costs time and misses listings that fill up with bids within minutes. Existing desktop options tend to wrap Chromium and sit heavy in RAM and VRAM, while basic cloud scrapers get blocked on datacenter IPs or spam notifications all day. Radar splits the work into a small always-on Rust server over Tailscale and a native desktop client for CachyOS KDE Plasma that drops its GPU context whenever closed to the tray.

**Status:** `v0.4.0` (Rust 2024 edition). See [docs/adr/0001-backlog-reconciliation.md](docs/adr/0001-backlog-reconciliation.md) for current reconciled decisions across the backlog, [docs/specification.md](docs/specification.md) for the original v1 baseline spec, and [fixtures/README.md](fixtures/README.md) for Dec 22, 2026 live WAF probe findings.

## Architecture

Radar is a single shared Cargo workspace so data types, platform parsers, Arabic/English text normalization, and filter rules stay in one place with no drift between server and client:

- `crates/radar-core`: shared domain models, the three boundary seams (`HttpTransport`, `Clock`, `NotificationTraySink`), `WreqTransport` (`wreq 0.16.5` + `wreq-util 0.2.1`), Arabic/English normalization, Cairo time schedule & jitter/backoff helpers, deterministic filter engine, isolated marketplace parsers (`scraper 0.29.0`), two-stage `ScraperEngine`, Gemini client, prompt renderer, and bridge protocol types.
- `crates/radar-storage`: real SQLite WAL repositories (`rusqlite 0.44.0`, bundled) for server (`ServerStore`) and desktop (`DesktopStore`, `PRAGMA user_version = 3` with `proposals`, `proposal_sync_state`, `prompt_templates`, `default_templates`, `system_prompts`, `drafts`, and `ai_settings`; legacy `past_proposals` was dropped in `v2`).
- `crates/radar-server`: headless Axum `0.8.9` sync/SSE/control server (zero Rune dependencies) enforcing strict Tailscale-only IP binding (`100.64.0.0/10` or `fd7a:115c:a1e0::/48`).
- `crates/radar-desktop`: native CachyOS KDE Plasma client on pinned `anomalyco/rune` (`c0c6c65`), `StatusNotifierItem` tray + `org.freedesktop.Notifications` click routing, KWallet hook via `rune::credentials`, `App::keep_running()` + `App::release_gpu_when_closed()`, loopback WebSocket bridge (`ws://127.0.0.1:8788`), and views for **Inbox**, **Bookmarked**, **Applications** (`Sent` / `Drafts`), **Filters**, and **Settings** (including **Drafting**).
- `extension/`: WXT Manifest V3 companion extension (Claude, ChatGPT, and Gemini `ai_generate` bridge shipped in `v0.4.0`; `auth_fetch`, `autofill_proposal`, and `npm` → `pnpm` migration tracked in `#14`).
- `deploy/desktop/`: KDE Plasma Wayland desktop integration (`dev.radar.desktop.desktop`, QtSvg-safe `hicolor/` SVG and PNG icon tree, `generate-icons.sh`, and user-level `install.sh`).
- `deploy/systemd/`: `radar-server.service` and `radar-desktop.service` (`--user` autostart with `--minimized`).
- `.github/workflows/build-server.yml`: off-VM `x86_64-unknown-linux-gnu` release build for `radar-server`.

```sh
# Test entire workspace
cargo test --workspace

# Build lean release server binary (zero Rune dependencies)
cargo build --release -p radar-server

# Headless UI snapshots + accessibility element tree dumps
cargo run -p radar-desktop -- --snap /tmp/radar_snaps/inbox.png --tree /tmp/radar_snaps/inbox.json --scene inbox --settle --size 1280x800
cargo run -p radar-desktop -- --snap /tmp/radar_snaps/filters.png --tree /tmp/radar_snaps/filters.json --scene filters --settle --size 1280x800
cargo run -p radar-desktop -- --snap /tmp/radar_snaps/settings.png --tree /tmp/radar_snaps/settings.json --scene settings --settle --size 1280x800
```

### Scraper and sync server

- Single `x86_64` Linux Rust binary built off-VM (to avoid OOM crashes compiling Rust and BoringSSL on 1 GB RAM) and deployed to an Azure for Students B2ats v2 or B1s VM via `scp` and `systemd`.
- Built on `axum` (0.8.9), `tokio`, `wreq` (0.16.5) with `wreq-util` for TLS/JA3/JA4 and HTTP/2 browser impersonation, `scraper` (0.29.0), and `rusqlite` (0.44.0, bundled SQLite in WAL mode).
- Polls each active platform every 30 to 45 seconds (jittered, ~35s average) during a configurable 12-hour Cairo time window using `ETag` and `If-Modified-Since`.
- Fetches detail pages only for unseen `(platform, external_id)` pairs, discards raw HTML immediately after parsing, and stores structured jobs raw before filtering (~20-50 MB/year expected) with a monotonic `seq_id`.
- Binds exclusively to the VM's Tailscale IP. Azure NSG denies all inbound traffic, with a single Standard Public IPv4 attached solely for outbound egress (Azure retired default outbound access for new VNets after March 31, 2026) and a $50 Azure Cost Management alert.

### Desktop client

- Native client targeting CachyOS on KDE Plasma, built on a pinned `dev` commit of `anomalyco/rune` (English UI in v1).
- Starts silently at login via `systemd --user` into a `StatusNotifierItem` tray icon showing the unread matched count.
- Uses `App::keep_running()` and `App::release_gpu_when_closed()` so closing the window tears down the GPU device and window surfaces while keeping sync, filtering, optional local scraping, tray updates, and `org.freedesktop.Notifications` active.
- Mirrors synced jobs in a local SQLite database (WAL mode) for offline browsing and instant filter testing, with credentials stored in KWallet via Linux Secret Service.
- Includes views for **Inbox** (with **Propose** drafting modal), **Bookmarked**, **Applications** (`Sent` / `Drafts`), **Filters** (named profile CRUD with live dry-run preview), and **Settings** (**Appearance**, **Notifications**, **Server**, **Sources**, **Storage**, **Templates**, and **Drafting**).

### Desktop integration (KDE Plasma Wayland)

Install the `.desktop` entry, `hicolor` app icons (`dev.radar.desktop`), and `radar-desktop.service` user unit without root privileges (works from both a repository checkout and an extracted desktop release tarball):

```sh
# From an extracted desktop release tarball (also installs the adjacent radar-desktop binary)
./radar-desktop-<tag>-x86_64-unknown-linux-gnu/install.sh

# Or from a repository checkout
./deploy/desktop/install.sh

# Optional: use a custom binary path (updates both Exec= and ExecStart=)
./deploy/desktop/install.sh --bin-path "$HOME/.local/bin/radar-desktop"

# Enable and start the systemd user unit (printed by install.sh; never run automatically)
systemctl --user daemon-reload
systemctl --user enable --now radar-desktop.service

# Remove only dev.radar.desktop.desktop and hicolor icons (preserves DB, config, binary, and unit)
./deploy/desktop/install.sh --uninstall
```

To regenerate the pre-rendered PNG icons from `deploy/desktop/hicolor/scalable/apps/dev.radar.desktop.svg` (requires `rsvg-convert`):

```sh
./deploy/desktop/generate-icons.sh
```

## Key Behaviors

**Targets and isolation.** Each platform lives in its own parser module behind a common interface, mapping site markup into shared job fields with optional metadata so feeds without structured budgets (like Khamsat requests) normalize cleanly.

| Platform | Endpoint |
| --- | --- |
| Mostaql | `mostaql.com/projects` |
| Khamsat | `khamsat.com/requests` |
| Nafezly | `nafezly.com/projects` |
| Kafiil | `kafiil.com/projects` |

**Sync contract.** Over Tailscale only (no public ports, reverse proxy, or custom TLS setup), the server exposes:

- `GET /jobs?since_seq={N}` for catch-up after startup or disconnect.
- `GET /events` (SSE) for newly scraped jobs and scraper health events; the client catches up first and deduplicates overlap by `seq_id`.
- Control and health endpoints to read per-platform health, change the 12-hour Cairo time window, pause or resume scraping globally, and enable or disable individual platforms on the server.

**Filtering and quiet hours.** Incoming jobs are evaluated locally against all active named Filter Profiles (logical OR across profiles). Each profile supports platform toggles, ANY/ALL include keywords, exclude keywords, case-insensitive matching with basic Arabic/English normalization (diacritics, alef/hamza/teh marbuta/alef maksura forms, whitespace), category/skill tags, min/max budget with `allow_missing_budget`, and max existing offers count. Quiet hours (configured independently in Cairo time, including overnight windows like 23:00-07:00) suppress desktop popups only: matched jobs still land in `Unread` and bump the tray badge, and exiting quiet hours never replays old notifications.

**Anti-bot resilience and local fallback.** HTTP 403 and 429 responses trigger per-platform exponential backoff without stalling healthy platforms. Three consecutive 403/429 responses or three consecutive zero-result parses emit a Scraper Health Warning notification. Any platform can be toggled to local fallback mode in Settings & Health, which pauses that platform on the server and runs the same shared scraper loop from the desktop's residential IP.

## Testing Strategy

The v1 design keeps tests centered on external contracts using real SQLite WAL databases, the real Axum router/SSE stream, recorded HTML fixtures, and the real filter engine across three boundary seams:

1. **Outbound HTTP transport:** wraps `wreq` so fixture HTML and simulated `304`/`403`/`429` responses cover two-stage fetching, parsing, deduplication, backoff, and health warnings offline.
2. **Clock:** drives the 12-hour Cairo time scrape window, jitter/backoff timing, and overnight quiet-hours transitions deterministically.
3. **OS notification and tray sink:** captures `org.freedesktop.Notifications` calls and tray badge updates during end-to-end tests from scrape to desktop dispatch.

Thin UI rendering, VRAM drop on close, KWallet integration, `systemd --user` autostart, and KDE Plasma tray/notification click handling are verified manually on CachyOS KDE Plasma.

## Out of Scope (v1)

- Unattended auto-apply (permanently excluded).
- Headless browsers (Playwright, Puppeteer, embedded Chromium).
- Re-polling already-scraped jobs for updated counts or descriptions.
- Platforms beyond Mostaql, Khamsat, Nafezly, and Kafiil.
- Public internet exposure, custom domains, or reverse proxies.
- Arabic RTL UI localization and non-CachyOS/KDE desktop targets.
- v2 analytics UI, `auth_fetch` / `autofill_proposal` extension handlers (`#14`), and auto-detected `Applications → Sent` syncing (`#13`). Keep confidential client material out of Free Tier AI prompts.

## Offline Server Backup Restore

Radar intentionally avoids in-app live SQLite restore so a restore can never race open WAL connections. All exported settings JSON files and SQLite backup snapshots are local and **unencrypted**.

To restore a `radar-server` backup snapshot created via `POST /backup/export` (or **Settings → Storage → Export server backup**):

```sh
# 1. Stop radar-server cleanly
sudo systemctl stop radar-server.service

# 2. Replace the database file and remove stale WAL/SHM sidecar files
sudo cp /path/to/radar-server-backup.db /var/lib/radar/server.db
sudo rm -f /var/lib/radar/server.db-wal /var/lib/radar/server.db-shm

# 3. Verify ownership and permissions match the service user
sudo chown radar:radar /var/lib/radar/server.db
sudo chmod 640 /var/lib/radar/server.db

# 4. Start radar-server (it automatically re-enables WAL mode on startup)
sudo systemctl start radar-server.service
sudo systemctl status radar-server.service
```

## Documentation

- [docs/adr/0001-backlog-reconciliation.md](docs/adr/0001-backlog-reconciliation.md): authoritative post-`v0.4.0` backlog reconciliation (supersedes stale v1 details in `specification.md`).
- [docs/specification.md](docs/specification.md): original v1 specification (problem statement, user stories, implementation decisions, testing seams, scope boundaries, and deployment notes).
