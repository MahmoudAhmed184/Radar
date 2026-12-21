# Radar

Personal job monitor for four Arabic-region freelance marketplaces: Mostaql, Khamsat (community requests), Nafezly, and Kafiil.

Manually checking four sites costs time and misses listings that fill up with bids within minutes. Existing desktop options tend to wrap Chromium and sit heavy in RAM and VRAM, while basic cloud scrapers get blocked on datacenter IPs or spam notifications all day. Radar splits the work into a small always-on Rust server over Tailscale and a native desktop client for CachyOS KDE Plasma that drops its GPU context whenever closed to the tray.

**Status:** Specification stage. No application code exists in this repository yet; see [docs/specification.md](docs/specification.md) for the full v1 design.

## Architecture

Radar is planned as a single shared Cargo workspace so data types, platform parsers, Arabic/English text normalization, and filter rules stay in one place with no drift between server and client.

### Scraper and sync server

- Single `x86_64` Linux Rust binary built off-VM (to avoid OOM crashes compiling Rust and BoringSSL on 1 GB RAM) and deployed to an Azure for Students B2ats v2 or B1s VM via `scp` and `systemd`.
- Built on `axum` (0.8.9), `tokio`, `wreq` (0.16.3) with `wreq-util` for TLS/JA3/JA4 and HTTP/2 browser impersonation, `scraper` (0.29.0), and `rusqlite` (0.44.0, bundled SQLite in WAL mode).
- Polls each active platform every 30 to 45 seconds (jittered, ~35s average) during a configurable 12-hour EET window using `ETag` and `If-Modified-Since`.
- Fetches detail pages only for unseen `(platform, external_id)` pairs, discards raw HTML immediately after parsing, and stores structured jobs raw before filtering (~20-50 MB/year expected) with a monotonic `seq_id`.
- Binds exclusively to the VM's Tailscale IP. Azure NSG denies all inbound traffic, with a single Standard Public IPv4 attached solely for outbound egress (Azure retired default outbound access for new VNets after March 31, 2026) and a $50 Azure Cost Management alert.

### Desktop client

- Native client targeting CachyOS on KDE Plasma, built on a pinned `dev` commit of `anomalyco/rune` (English UI in v1).
- Starts silently at login via `systemd --user` into a `StatusNotifierItem` tray icon showing the unread matched count.
- Uses `App::keep_running()` and `App::release_gpu_when_closed()` so closing the window tears down the GPU device and window surfaces while keeping sync, filtering, optional local scraping, tray updates, and `org.freedesktop.Notifications` active.
- Mirrors synced jobs in a local SQLite database (WAL mode) for offline browsing and instant filter testing, with credentials stored in KWallet via Linux Secret Service.
- Scoped to three views: **Inbox** (filterable job list, detail pane, status triage for `Unread`/`Saved`/`Applied`/`Dismissed`, open in browser), **Filters** (named profile CRUD with live dry-run preview), and **Settings & Health** (quiet hours, platform health, local fallback toggles, remote server schedule and pause controls).

## Key Behaviors

**Targets and isolation.** Each platform lives in its own parser module behind a common interface, mapping site markup into shared job fields with optional metadata so feeds without structured budgets (like Khamsat requests) normalize cleanly.

| Platform | Endpoint |
| --- | --- |
| Mostaql | `mostaql.com/projects` |
| Khamsat | `khamsat.com/community/requests` |
| Nafezly | `nafezly.com/projects` |
| Kafiil | `kafiil.com/projects` |

**Sync contract.** Over Tailscale only (no public ports, reverse proxy, or custom TLS setup), the server exposes:

- `GET /jobs?since_seq={N}` for catch-up after startup or disconnect.
- `GET /events` (SSE) for newly scraped jobs and scraper health events; the client catches up first and deduplicates overlap by `seq_id`.
- Control and health endpoints to read per-platform health, change the 12-hour EET window, pause or resume scraping globally, and enable or disable individual platforms on the server.

**Filtering and quiet hours.** Incoming jobs are evaluated locally against all active named Filter Profiles (logical OR across profiles). Each profile supports platform toggles, ANY/ALL include keywords, exclude keywords, case-insensitive matching with basic Arabic/English normalization (diacritics, alef/hamza/teh marbuta/alef maksura forms, whitespace), category/skill tags, min/max budget with `allow_missing_budget`, and max existing offers count. Quiet hours (configured independently in EET, including overnight windows like 23:00-07:00) suppress desktop popups only: matched jobs still land in `Unread` and bump the tray badge, and exiting quiet hours never replays old notifications.

**Anti-bot resilience and local fallback.** HTTP 403 and 429 responses trigger per-platform exponential backoff without stalling healthy platforms. Three consecutive 403/429 responses or three consecutive zero-result parses emit a Scraper Health Warning notification. Any platform can be toggled to local fallback mode in Settings & Health, which pauses that platform on the server and runs the same shared scraper loop from the desktop's residential IP.

## Testing Strategy

The v1 design keeps tests centered on external contracts using real SQLite WAL databases, the real Axum router/SSE stream, recorded HTML fixtures, and the real filter engine across three boundary seams:

1. **Outbound HTTP transport:** wraps `wreq` so fixture HTML and simulated `304`/`403`/`429` responses cover two-stage fetching, parsing, deduplication, backoff, and health warnings offline.
2. **Clock:** drives the 12-hour EET scrape window, jitter/backoff timing, and overnight quiet-hours transitions deterministically.
3. **OS notification and tray sink:** captures `org.freedesktop.Notifications` calls and tray badge updates during end-to-end tests from scrape to desktop dispatch.

Thin UI rendering, VRAM drop on close, KWallet integration, `systemd --user` autostart, and KDE Plasma tray/notification click handling are verified manually on CachyOS KDE Plasma.

## Out of Scope (v1)

- Unattended auto-apply (permanently excluded).
- Headless browsers (Playwright, Puppeteer, embedded Chromium).
- Re-polling already-scraped jobs for updated counts or descriptions.
- Platforms beyond Mostaql, Khamsat, Nafezly, and Kafiil.
- Public internet exposure, custom domains, or reverse proxies.
- Arabic RTL UI localization and non-CachyOS/KDE desktop targets.
- v2 analytics UI and v2 assisted proposal drafting (v1 only reserves `past_proposals`, `default_templates`, `system_prompts`, and `drafts` in local SQLite, plus KWallet storage, so future `gemini-helium` drafting and a Manifest V3 companion extension can plug in cleanly; keep confidential client material out of Free Tier prompts).

## Documentation

- [docs/specification.md](docs/specification.md): problem statement, user stories, implementation decisions, testing seams, scope boundaries, and deployment notes.
