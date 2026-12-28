# Radar architecture and specification

This document describes the current Radar codebase at `v0.6.1`. For setup and restore commands, see [README.md](../README.md). For fixture provenance, see [fixtures/README.md](../fixtures/README.md).

## Workspace layout

Radar is a single Rust 2024 Cargo workspace (`version = "0.6.1"`, `rust-version = "1.100"`, `resolver = "3"`) with four crates:

- `crates/radar-core`: shared domain models, boundary traits (`HttpTransport`, `Clock`, `NotificationTraySink`), `WreqTransport`, optional `moli` browser fallback, four marketplace parsers, deterministic filter engine, Cairo time schedule helpers, scoring, prefill math, Gemini client, health report sanitizer, settings export and import types, tracking logic, and WebSocket bridge protocol types.
- `crates/radar-storage`: SQLite WAL stores (`ServerStore`, `DesktopStore`), migrations, FTS5 trigram search, analytics aggregation, settings transfer, backup helpers, and cleanup queries.
- `crates/radar-server`: headless Axum HTTP and SSE server with zero Rune dependencies.
- `crates/radar-desktop`: native cross-platform client (Linux, Windows, and macOS) on Rune, background sync and local scraping coordinator, loopback WebSocket bridge, OS system keyring integration, and launch-at-login (`--minimized`) helpers.

Supporting directories:

- `extension/`: WXT Manifest V3 companion extension (`pnpm@12.30.1`, TypeScript, Vitest) targeting Chrome and Firefox.
- `deploy/desktop/`: `dev.radar.desktop.desktop`, `hicolor` SVG and PNG icons (`16` through `512`), `generate-icons.sh`, and `install.sh`.
- `deploy/systemd/`: `radar-server.service` and `radar-desktop.service`.
- `.github/workflows/`: `ci.yml`, `build-server.yml`, and `release.yml`.

Workspace lints deny `unsafe_code`, `unused_must_use`, `await_holding_lock`, `await_holding_refcell_ref`, and `dbg_macro`, and warn on `todo`.

## Key dependencies and Cargo features

### Core, storage, and server

- `axum 0.8.9`: `http1`, `json`, `query`, `tokio` (no default features).
- `tokio 1.55.0`: minimal per-crate features (no `full`). Both `radar-server` and `radar-desktop` run with 2 worker threads.
- `wreq 0.16.5`: `cookies`, `gzip`, `brotli`, `deflate`, `json`, `stream` (`zstd` and `prefix-symbols` omitted; `btls-sys` is the sole BoringSSL/OpenSSL C library in the workspace and `prefix-symbols` breaks macOS/Windows linking).
- `wreq-util 0.2.1`: `emulation`.
- `scraper 0.29.0`: synchronous `html5ever` CSS parsing so non-`Send` DOM values never cross `.await`.
- `rusqlite 0.44.0`: `bundled`, `cache` (no default features; `cache` enables `Connection::prepare_cached`).
- `chrono 0.4.46`, `chrono-tz 0.10.4` (`Africa/Cairo`), `fs4 1.1.1` (cross-platform disk-space checks without `df`), `regex 1.13.2`, `url 2.5.9`, `rand 0.10.5`, `serde 1.0.230`, `serde_json 1.0.157`, `clap 4.6.10`, `thiserror 2`, `tracing 0.1.45`.

### Desktop UI stack

The workspace pins `anomalyco/rune` to commit `c0c6c65f1516458136389c8c93b66e73a67eea2a` with `default-features = false`:

- `rune` (workspace common): `a11y-tree`, `accessibility`, `autohint`, `cpu-boot`, `css-grid`, `desktop-shell`, `devtools`, `embedded-fonts`, `full-runtime`, `headless`, `icons`, `json`, `native-file-dialog`, `partial-damage`, `png`, `retained-paint`, `text-edit`, `text-full`, `text-selection`, `tt-hinting`, `uber-shaders`, `virtual-list`. Unused `layer-effects`, `svg`, media, spellcheck, `wayland-csd`, web, and runtime `wgsl-compiler` stay disabled. `devtools` stays enabled for debug `--snap` and `--tree` runs.
- `rune` (target-gated in `crates/radar-desktop/Cargo.toml`): Linux enables `dbus` and `x11`; macOS enables `metal-backend` and `macos-standard-menus`; Windows uses Rune's direct Win32/DX12 stack.
- OS action helpers in `crates/radar-desktop`: Rune native clipboard and `FileDialogs::native()` (`NSOpenPanel`/`NSSavePanel` on macOS, Win32 `IFileDialog` on Windows, XDG Desktop Portal on Linux), `sysinfo 0.40.5` (`system` feature) for live browser detection, `open 5.4.5` (`shellexecute-on-windows`, non-Linux) / `xdg-open` with `XDG_ACTIVATION_TOKEN` (Linux), and Windows `winreg 0.56.0` for `App Paths` browser discovery.
- `rune-kit`: `menu` and `shell-layout` at workspace level, plus `chart` and `table` in `radar-desktop`. `extra-widgets` is disabled.
- `rune-theme-opencode`: `slim-web-icons`.
- `rune-notify`: default features for cross-platform desktop notifications (FDO Notifications/portal on Linux, WinRT Toast with `AppUserModelID` on Windows, `UNUserNotificationCenter` on macOS) and click/action routing.

Per-OS native build prerequisites for `wreq`'s BoringSSL (`btls-sys`):

- **Linux**: `build-essential`, `cmake`, `clang`, `libclang-dev`, `perl`, `pkg-config`, plus Vulkan/Wayland/XKB runtime libraries for `radar-desktop`.
- **macOS (`aarch64-apple-darwin`)**: Xcode Command Line Tools and `cmake`.
- **Windows (`x86_64-pc-windows-msvc`)**: MSVC Build Tools, LLVM (`libclang`), `cmake`, `nasm`, and Perl (Strawberry Perl).

Release profile sets `opt-level = "s"`, `lto = "thin"`, `strip = "symbols"`, `panic = "abort"`, and `codegen-units = 4`. Large Rune crates raise `codegen-units`, and compute leaf crates (`rune-cpu-boot`, `rune-motion`, `rune-paint`, `rune-layout`, `rune-shape`, `rune-svg`) use `opt-level = 3`.

## Scraping pipeline and anti-bot handling

| Platform | Listing URL |
| --- | --- |
| Mostaql | `https://mostaql.com/projects` |
| Khamsat | `https://khamsat.com/requests` |
| Nafezly | `https://nafezly.com/projects` |
| Kafiil | `https://kafiil.com/projects` |

Key pipeline rules:

- Each marketplace has an isolated parser implementing `PlatformParser` in `crates/radar-core/src/platforms/`.
- Active platforms poll every 30 to 45 seconds (jittered) during a configurable 12-hour daily window in Cairo time (`chrono_tz::Africa::Cairo`), sending `ETag` and `If-Modified-Since` headers.
- Stage 2 fetches detail pages only for unseen `(platform, external_id)` pairs and discards raw HTML immediately after parsing.
- `WreqTransport::chrome_default()` uses `Profile::Chrome149` with automatic `deflate, gzip, br` decompression, redirects, and a shared cookie jar. Internal `import_netscape_cookies_into` loads cookies returned by the optional on-demand `moli` browser fallback (`BrowserFallback::from_env()`), coordinated through `PriorityGate`.
- Anti-bot and soft-404 marker checks run as single-pass compiled regexes. HTTP `403`, `429`, and `202`, `x-amzn-waf-action`, `cf-mitigated`, and challenge markers trigger per-platform exponential backoff without stalling healthy platforms.
- Three consecutive HTTP blocks or three consecutive zero-result parses emit a health warning. Coverage-gap checks detect outage gaps and zero-overlap listing polls, exportable as sanitized JSON health reports.
- `MonitoringMode` has two values: `Radar` (UI label **Remote**) and `Local` (runs the shared scraper loop from the desktop residential IP).
- Explicit opt-in live tracking (`tracked_jobs`, up to 25 active items) and manual **Refresh details** re-poll selected projects with cooldowns and non-destructive field merging (`merge_detail_non_destructive`).

## Storage schema

Both SQLite stores open in WAL mode with `synchronous = NORMAL`, `foreign_keys = ON`, `busy_timeout = 5000`, `temp_store = MEMORY`, `cache_size = -2000`, `auto_vacuum = INCREMENTAL` on newly created databases, and a prepared statement cache capacity of `96`. All stored timestamps use UTC `YYYY-MM-DDTHH:MM:SSZ`. `jobs.posted_at` remains nullable when unparseable. Analytics uses an isolated fixed `UTC+2` helper.

### `ServerStore` (`PRAGMA user_version = 5`)

Tables:

- `jobs`: raw scraped listings with monotonic `seq_id`, unique `(platform, external_id)`, contract metadata (`project_type`, `renew_every`, `renew_raw`, `budget_raw`, `duration_days`, `duration_raw`, `project_status`, `client_metrics_json`), and Stage 2 detail tracking (`detail_status`, `detail_fetched_at`, `detail_last_attempt_at`, `detail_error`).
- `server_config`: Cairo scrape window, global pause flag, and enabled platforms.
- `platform_health`: per-platform status, failure counters, backoff timestamp, `ETag` and `Last-Modified` headers, `last_new_job_at`, `coverage_warning_json`, and `last_listing_ids_json`.
- `tracked_jobs`, `tracked_events`, `tracked_meta`: live tracking state and append-only event log.

Migration history: `v0 -> v1` creates core tables; `v1 -> v2` adds contract, duration, status, and client metrics columns; `v2 -> v3` adds detail refresh columns; `v3 -> v4` adds coverage warning columns; `v4 -> v5` adds tracking tables.

### `DesktopStore` (`PRAGMA user_version = 20`)

Tables:

- Core archive and sync: `jobs` (adds independent triage flags, `notes`, and `search_text_norm`), `jobs_fts` (external-content FTS5 trigram table synced by `jobs_fts_ai`, `jobs_fts_au`, and `jobs_fts_ad` triggers), `sync_state`, `filter_profiles` (includes `categories_json`, `allow_missing_category`, `project_type_filter`), `quiet_hours_config`, `platform_preferences`, `local_scraper_state`, `tracked_jobs`, and `tracked_events`.
- Proposals, templates, and drafting: `proposals`, `proposal_sync_state`, `prompt_templates`, `default_templates`, `system_prompts`, `drafts` (stores `style_example_ids_json`), `ai_settings` (includes `gemini_base_url`), `prefill_settings` (`price_position_pct`, `extra_days`), and `freelancer_personas` (UUID v4 `id`).
- Scoring: `client_profiles_cache`, `freelancer_profile`, `apply_policies`, `apply_decisions`, and `apply_audit_log`.

Notable migration milestones:

- `v1 -> v2`: adds `proposals`, `proposal_sync_state`, `prompt_templates`, `ai_settings`, and drops legacy `past_proposals`.
- `v2 -> v3`: adds Gemini thinking level, temperature toggle, max tokens toggle, and `gemini-helium` with `8192` token defaults.
- `v3 -> v4`: splits `local_fallback_config` into `platform_preferences` and mode-scoped `local_scraper_state`.
- `v4 -> v5`: adds contract, duration, status, client metrics columns, `project_type_filter`, and effective-posted index.
- `v5 -> v6`: creates `jobs_fts` and triggers.
- `v6 -> v7`: adds Stage 2 detail tracking columns.
- `v7 -> v8`: ensures coverage warning columns exist on `local_scraper_state`.
- `v8 -> v9`: creates desktop `tracked_jobs` and `tracked_events`.
- `v9 -> v10`: adds `jobs.notes` and merges linked `proposals.notes` into `jobs.notes`.
- `v10 -> v11`: adds `default_templates.is_default` and `normalized_category`.
- `v11 -> v12`: creates `prefill_settings`.
- `v12 -> v13`: renames legacy `quick_apply_settings` to `prefill_settings` if present and updates `execution_mode`.
- `v13 -> v14`: adds `system_prompts` unique indexes.
- `v14 -> v15`: renames `drafts.past_proposal_ids_json` to `style_example_ids_json`.
- `v15 -> v16`: creates `freelancer_personas`.
- `v16 -> v17`: creates scoring tables (`client_profiles_cache`, `freelancer_profile`, `apply_policies`, `apply_decisions`, `apply_audit_log`).
- `v17 -> v18`: adds `ai_settings.gemini_base_url` (`migrate_v17_to_v18` in `crates/radar-storage/src/proposal_store.rs`). No consent table is created.
- `v18 -> v19`: drops legacy `sync_state.signalr_server_url` and remaps legacy `signalr` rows to `radar` and `server`.
- `v19 -> v20`: adds `idx_proposals_job_id`, `idx_drafts_job_id`, `idx_drafts_platform_status_updated`, `idx_jobs_scraped_at`, `idx_jobs_visible_posted`, and `idx_jobs_noncanonical_ts`.

`DesktopStore` no longer exposes `get_proposal`, `create_proposal`, `link_proposal_to_job`, or `delete_proposal`. `Sent` applications come exclusively from automated `auth_fetch` sync.

## Server HTTP and SSE API

`radar-server` binds only to a Tailscale IP (`100.64.0.0/10` or `fd7a:115c:a1e0::/48`). It reads `--bind-ip` (`RADAR_BIND_IP`, auto-detected via `tailscale ip -4`/`-6` with OS default install path fallbacks when omitted), `--port` (`RADAR_PORT`, default `8787`), and `--db` (`RADAR_DB_PATH`, defaulting to `/var/lib/radar/server.db` on Linux and the user's local application data directory on macOS and Windows).

Routes exposed by `build_router`:

| Method and path | Purpose |
| --- | --- |
| `GET /jobs` | Catch-up query (`since_seq`, `limit`). |
| `POST /jobs/{platform}/{external_id}/refresh-detail` | On-demand Stage 2 detail refresh with cooldowns. |
| `GET /tracked` | List tracked projects. |
| `GET /tracked/events` | Catch-up stream for tracked project changes. |
| `PUT /tracked/{platform}/{external_id}` | Start tracking a project (`409 Conflict` over the 25-item cap). |
| `DELETE /tracked/{platform}/{external_id}` | Stop tracking a project. |
| `POST /tracked/{platform}/{external_id}/check` | Trigger an immediate tracked project check. |
| `GET /events` | SSE stream of new jobs, health updates, and tracking events. |
| `GET /health` | Per-platform scraper health and schedule snapshot. |
| `POST /health/{platform}/acknowledge-gap` | Clear an acknowledged coverage-gap warning. |
| `PUT /config/schedule` | Update the 12-hour Cairo scrape window. |
| `POST /control/pause` | Pause server scraping globally. |
| `POST /control/resume` | Resume server scraping globally. |
| `PUT /control/platforms/{platform}` | Enable or disable scraping for one platform on the server. |
| `POST /backup/export` | Stream a consistent offline `VACUUM INTO` SQLite backup. |

## Desktop client and UI

`radar-desktop` uses `APP_ID = dev.radar.desktop`, single-instance enforcement (`rune::single_instance`), embedded 256×256 app icon (`rune::set_app_icon`), `Titlebar::new(38.0).own_frame(true)`, native `ColorScheme` sync (`App::color_scheme` / `Tx::set_color_scheme`), `ResizeSync::On` (Windows drag-resize sync), `tab_visits_controls(true)` (macOS full keyboard Tab navigation), `trim_c_heap_at_rest(true)` (Linux glibc rest trim), Windows release `/SUBSYSTEM:WINDOWS` + 8 MiB MSVC stack (`crates/radar-desktop/build.rs`), and `--minimized` launch-at-login helpers (`systemd --user` or XDG autostart on Linux, `LaunchAgent` plist on macOS, `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` on Windows). Environment overrides are `RADAR_DB_PATH` and `RADAR_SERVER_URL`.

Runtime lifecycle and performance:

- `App::keep_running()` and `App::release_gpu_when_closed()` drop the GPU context when closed to the tray while keeping background sync, filtering, optional local scraping, tray badge/tooltip updates (monochrome template icon on macOS, tooltip fallback on Windows), and notifications active.
- Background updates use domain-scoped wakes, windowless deferral, and reactive idle loops.
- `SecretStore` wraps the OS system keyring (`Credentials::system()`: Keychain on macOS, Credential Manager on Windows, Secret Service / KWallet on Linux) off UI paths using slots `dev.radar.desktop.gemini-helium` and `dev.radar.desktop.radar-bridge-token`.
- Lists in **Inbox**, **Applications**, and **Drafts** are virtualized. `Kit` and tray icons are cached, collapsed inspector panels skip layout, and filter popovers build lazily.
- The **Filter Profile** wizard keys steps as `ff-scope-body`, `ff-keywords-body`, and `ff-limits-body`, and uses `Spring::NONE` with cached `still_kit`. Sidebar **Sources** rows avoid spring lag.

### Views and navigation

Sidebar views (6):

- **Inbox**: Split Inspector job feed with FTS5 search, multi-select filters, deferred arrival banner, **Propose**, **Prefill**, **Track**, **Refresh details**, and note popover.
- **Bookmarked**: Saved jobs sharing the Split Inspector and note popover.
- **Notes**: Auto-saving editor backed by `jobs.notes` and unlinked `proposals.notes` (`600 ms` debounce, immediate flush on blur, selection change, `Command+W`, and quit).
- **Applications**: **Sent** (auto-detected proposals, quota strip, local outcome and pinning) and **Drafts** (auto-saved composer drafts, ranked review queue, **Prefill**, **Delete**).
- **Tracked**: **Active** (capped at 25) and **Stopped** tabs with a vertical change-history timeline.
- **Analytics**: Tabbed deck with **Overview**, **Market**, and **Profiles** tabs on an isolated `UTC+2` clock helper.

The sidebar also contains **Filters** with multi-select **Sources** rows and a 3-step **Filter Profile** wizard dialog (**Scope**, **Keywords**, **Limits & Review**) with live match preview.

### Settings tabs

The modal **Settings** dialog has 8 tabs organized in 4 groups:

- General: **Appearance** (theme mode and launch-at-login toggle), **Notifications** (per-platform alert mute, Cairo quiet hours, delivery controls, test notification).
- Data and scraping: **Sources** (per-platform enable toggles, health status, **Copy health report**), **Server** (`Remote` or `Local` mode, Tailscale URL, Cairo scrape window, pause and resume controls, local residential IP controls), **Storage** (local DB info, settings JSON export and import, desktop backup, **Export server backup**, history cleanup).
- Connections: **Connections** (default drafting mode, Gemini API key, model, custom base URL, thinking level, temperature, max output tokens, Test Connection, and loopback WebSocket bridge settings).
- Workflow: **Prompts** (prompt templates, system prompts, freelancer personas), **Prefill** (static templates, pricing position %, extra days, scoring policy, client screening, workload limits, safety limits, job preferences, Mostaql bid quota, decision history).

### Keyboard shortcuts

Global shortcuts: `Command+K` (command palette), `Command+,` (**Settings**), `Command+N` (new filter profile), `Command+W` (flush notes and close window to tray), `Command+Q` (quit), and Rune's sidebar toggle.

Single-key shortcuts (blocked when menus, modals, dialogs, or text inputs are active): `J` and `K` (move selection), `B` (bookmark), `T` (track), `O` (open in browser), `A` (trigger **Prefill**), `N` (toggle note popover), and `Escape` (dismiss topmost overlay).

### Loopback WebSocket bridge and extension

`radar-desktop` hosts `ws://127.0.0.1:8788` (`protocol_version: 1`) with bearer token auth within `2s`, origin pinning for `chrome-extension://` and `moz-extension://`, `20s` keepalive pings, close codes `4001` (displaced) and `4002` (auth failed), and three commands: `ai_generate` (with `launched_tab` and `CloseLaunchedTab`), `auth_fetch`, and `autofill_proposal`.

Read-only HTTPS GET `auth_fetch` allowlists match in both `crates/radar-core/src/bridge_protocol.rs` and `extension/src/entities/marketplace/hosts.ts`:

- `mostaql.com`: `/`, `/dashboard/bids`, `/project/`, `/projects`, `/u/`
- `khamsat.com`: `/user/`, `/requests`
- `nafezly.com`: `/`, `/project/`, `/projects`, `/u/`, `/my/`, `/deals/`
- `kafiil.com`: `/u/`, `/user/`, `/project/`, `/projects`

The root `"/"` entry matches only the exact root path. Embedded credentials, explicit ports, fragments, and path traversal sequences are rejected.

## Testing and snapshot verification

Integration tests use real SQLite WAL databases, the real Axum router and SSE stream, recorded fixtures, and the real filter engine across three boundary seams:

1. `HttpTransport`: injects recorded HTML and JSON plus simulated `202`, `304`, `403`, and `429` responses offline.
2. `Clock`: drives Cairo scrape windows, jitter, backoff, and overnight quiet hours deterministically.
3. `NotificationTraySink`: records desktop notifications, **Prefill** actions, and tray badge updates.

CI runs:

- Hygiene (Linux runner): `cargo fmt --all --check`, fixture `<script>` check on `.html` files, systemd unit checks, `cargo tree --locked -p radar-server` Rune-free check, `cargo deny check advisories sources --show-stats`, `desktop-file-validate`, SVG and PNG icon parity checks, and an isolated `install.sh` smoke test.
- Server suite (Linux runner): `cargo clippy --locked -p radar-core -p radar-storage -p radar-server --all-targets --no-deps -- -D warnings` and `cargo nextest run --profile ci --locked -p radar-core -p radar-storage -p radar-server --no-fail-fast`.
- Coverage (Linux runner): `cargo llvm-cov nextest --profile ci --locked -p radar-core -p radar-storage -p radar-server --lcov --output-path lcov.info`.
- Desktop suite (Linux runner): `cargo clippy --locked -p radar-desktop --all-targets --no-deps -- -D warnings`, `cargo nextest run --profile ci --locked --no-fail-fast -p radar-desktop`, and headless PNG plus JSON element-tree checks via `--snap`, `--tree`, `--scene`, `--settle`, and `--size 1280x800` across scenes including `inbox`, `settings`, `settings-general`, `settings-providers`, `settings-bridge`, `settings-drafting`, `settings-estimates`, `settings-scoring`, `settings-prefill`, `settings-applications`, `settings-sources`, `settings-server`, `settings-network`, `settings-maintenance`, `prefill-preview`, `filter-form`, `cmd-palette`, `composer`, `applications`, and `applications-drafts`.
- Windows suite (`x86_64-pc-windows-msvc`): `cargo clippy --locked --workspace --all-targets --no-deps -- -D warnings` and `cargo nextest run --profile ci --locked --workspace --no-fail-fast`.
- macOS suite (`aarch64-apple-darwin`): `cargo clippy --locked --workspace --all-targets --no-deps -- -D warnings` and `cargo nextest run --profile ci --locked --workspace --no-fail-fast`.
- Extension suite: `pnpm install --frozen-lockfile`, `pnpm run typecheck`, `pnpm test`, `pnpm run build`, and `pnpm run build:firefox`.

Manual verification on Linux, Windows, and macOS covers GPU VRAM drop on close, system keyring round-trips, launch-at-login (`--minimized`), native file dialogs, tray rendering, and live notification click and **Prefill** action routing.

## Deployment and scope boundaries

- Off-VM `x86_64-unknown-linux-gnu` release builds run in `.github/workflows/build-server.yml` and `.github/workflows/release.yml` so BoringSSL and Rust do not OOM a 1 GB VM.
- Target host is an Azure for Students B2ats v2 or B1s Linux VM with a deny-all inbound NSG, one Standard Public IPv4 for outbound scraping egress, Tailscale-only access, and a $50 budget alert.
- Permanent and current exclusions: unattended auto-apply, Playwright, Puppeteer, embedded Chromium, automatic discovery re-polling of all listings, platforms beyond the four listed above, public internet exposure, and Arabic RTL UI localization.
