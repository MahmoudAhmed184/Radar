# Changelog

All notable changes to Radar are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [0.1.0-alpha.1] - 2026-12-22

First V1 alpha pre-release of **Radar**, built as a shared Rust 2024 workspace on `rustc 1.100.0`.

### Added
- **`radar-core`**: shared domain models, three boundary seams (`HttpTransport`, `Clock`, `NotificationTraySink`), `WreqTransport` (`wreq 0.16.5` + `wreq-util 0.2.1`, `Profile::Chrome136`), Arabic/English normalization and budget/offers parsing, EET schedule & quiet-hours helpers, 30–45s jittered polling, exponential backoff, deterministic multi-profile filter engine with dry-run preview, isolated `scraper 0.29.0` parsers for Mostaql, Khamsat (`community/requests`), Nafezly, and Kafiil, and two-stage `ScraperEngine` discarding raw HTML immediately after parsing.
- **`radar-storage`**: SQLite WAL repositories (`rusqlite 0.44.0` bundled) with monotonic `seq_id`, `(platform, external_id)` deduplication, desktop sync cursor, filter profiles, quiet hours, local fallback telemetry, and reserved v2 tables (`past_proposals`, `default_templates`, `system_prompts`, `drafts`).
- **`radar-server`**: lean headless Axum `0.8.9` sync/SSE/control server (zero Rune dependencies) enforcing strict Tailscale-only IP binding (`100.64.0.0/10` or `fd7a:115c:a1e0::/48`).
- **`radar-desktop`**: native CachyOS KDE Plasma client on pinned `anomalyco/rune` (`c0c6c65f1516458136389c8c93b66e73a67eea2a`) with `App::keep_running()`, `App::release_gpu_when_closed()`, `--minimized` windowless tray start, `StatusNotifierItem` badge, `org.freedesktop.Notifications` click routing, KWallet/Secret Service hook via `rune::credentials`, and the three V1 views (`Inbox`, `Filters`, `Settings & Health`).
- **CI/CD & Deployment**: `rust-toolchain.toml`, `.config/nextest.toml`, `.cargo/config.toml`, workspace strict lints, `deploy/systemd/` units, and GitHub Actions pipelines (`ci.yml` with hygiene, `mold`, `nextest`, `cargo-llvm-cov` LCOV coverage, and headless Rune PNG/JSON element-tree gate; `build-server.yml`; `release.yml` publishing tarballs + `SHA256SUMS.txt`).
- **Test suite**: 17 integration/headless tests green across `radar-core`, `radar-storage`, `radar-server`, and `radar-desktop`.

### Known Alpha Notes (Dec 22, 2026 Live Probe)
- **Kafiil** (`https://kafiil.com/projects`): returned HTTP `200` over plain `wreq 0.16.5` (`Profile::Chrome136`).
- **Mostaql** (`https://mostaql.com/projects`) and **Khamsat** (`https://khamsat.com/community/requests`): returned AWS WAF `HTTP 202 x-amzn-waf-action: challenge` from the probe VM.
- **Nafezly** (`https://nafezly.com/projects`): returned Cloudflare `HTTP 403 cf-mitigated: challenge` from the probe VM.
- Radar strictly excludes headless browsers and challenge solving; challenged sites back off exponentially and raise a Scraper Health Warning after 3 consecutive blocks so users can switch platforms to local residential-IP fallback.
- Manual verification pending on CachyOS KDE Plasma: real GPU VRAM drop on close-to-tray, live KWallet round-trip, `systemd --user` autostart, and live KDE tray/notification click activation.
