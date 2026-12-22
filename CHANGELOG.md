# Changelog

All notable changes to Radar are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [0.1.1] - 2026-12-23

Patch release fixing an immediate startup panic in the non-headless `radar-desktop` binary.

### Fixed
- **Desktop startup panic without an entered Tokio runtime**: Updated `DesktopEngine::spawn_local_fallback_loops` to accept an explicit `handle: &tokio::runtime::Handle` and spawn background tasks via `handle.spawn(...)` instead of bare `tokio::spawn(...)` (`crates/radar-desktop/src/engine.rs`), matching `run_sse_loop` and `ui::state::AppState::tokio_handle` without holding `rt.enter()` across `app.run()`.
- **Regression coverage**: Added synchronous `spawn_local_fallback_loops_works_without_ambient_tokio_runtime` test in `crates/radar-desktop/tests/desktop_e2e_tests.rs` verifying fallback loop spawning outside any entered Tokio runtime.

## [0.1.0] - 2026-12-22

First full V1 release of **Radar** — a Tailscale-only freelance job monitor for Mostaql, Khamsat (`community/requests`), Nafezly, and Kafiil with a zero-GPU-idle native OpenCode-styled Rune desktop client for CachyOS KDE Plasma.

### Changed & Improved
- **OpenCode Rune UI redesign & native kit refactor**: Adopted `rune-theme-opencode` (`@opencode/ui` palette, Inter + IBM Plex Mono fonts, SVG icons) and replaced custom UI markup/overrides across Inbox, Filters, Settings, and Sidebar with native `rune-kit` components (`SplitView`, `Sidebar`, `SidebarSection`, `SidebarRow`, `Toolbar`, `SidebarToggle`, `ListRow`, `SegmentedControl`, `Field`, `Callout`, `Switch`, `Checkbox`, `TextInput`, `Button`, `Badge`, `Divider`, `ScrollBar`).
- **Collapsible `0px` sidebar with SQLite persistence**: Added OpenCode's `SplitView` collapsible sidebar with spring/slide animation, persistent toolbar reopen button with unread indicator, full-width expanded main pane, and persisted `sidebar_collapsed` state across restarts.
- **Layout alignment & compact responsiveness**: Aligned all 8 sidebar trailing indicators on one `20×20` centered vertical axis via `SidebarRow`; renamed `"Settings & Health"` to `"Settings"`; aligned `Desktop Quiet Hours (EET)` and `Remote Server (Tailscale)` cards to equal height, header height, and bottom form baselines; wrapped Settings in a native `ScrollBar` viewport so `960×620` clips and scrolls cleanly above `status-bar`.
- **CI/CD & release pipeline**: Added OOM-safe Rune codegen settings (`rune-kit-core`, `rune-theme-opencode`), restricted fixture `<script>` checks to `.html` files, and updated `release.yml` to publish stable `vX.Y.Z` tags as full `Latest` GitHub Releases with release notes sourced from `CHANGELOG.md`.
- **Verification**: 21/21 workspace tests green (`radar-core`: 10, `radar-storage`: 3, `radar-server`: 2, `radar-desktop`: 6) and 18/18 headless Rune PNG + element-tree captures verified with `0` warnings, `0` visible out-of-bounds nodes, and `0` zero-size interactive controls.

### Known Platform Notes
- **Kafiil** (`https://kafiil.com/projects`): returned HTTP `200` over plain `wreq 0.16.5` (`Profile::Chrome136`) in the Dec 22, 2026 live probe.
- **Mostaql** (`https://mostaql.com/projects`) and **Khamsat** (`https://khamsat.com/community/requests`): returned AWS WAF `HTTP 202 x-amzn-waf-action: challenge` from the probe VM.
- **Nafezly** (`https://nafezly.com/projects`): returned Cloudflare `HTTP 403 cf-mitigated: challenge` from the probe VM.
- Radar strictly excludes headless browsers and challenge solving; challenged sites back off exponentially and raise a Scraper Health Warning after 3 consecutive blocks so users can switch platforms to local residential-IP fallback in **Settings**.
- Manual verification pending on CachyOS KDE Plasma: real GPU VRAM drop on close-to-tray, live KWallet round-trip, `systemd --user` autostart, and live KDE tray/notification click activation.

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
