# Changelog

All notable changes to Radar are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [0.5.0] - 2026-12-27

Major feature and UI/UX release shipping the redesigned monochrome OpenCode desktop workspace (Inbox, Applications, Notes, Tracked, Analytics, Settings, and 3-step Filter Profile wizard), live job tracking, full-archive FTS5 search, automated multi-platform proposal sync, Prefill with live pricing formula, scoring & personas, settings backup/transfer, and full removal of SignalR and legacy standing-consent code.

### Added
- **Redesigned Split Inspector workspace & Notes page** (`radar-desktop`): Unified Split Inspector across **Inbox**, **Applications**, and **Tracked** with hover-only card actions, right-rail inspector toggle, toolbar sticky-note popover (`N`), and a dedicated **Notes** sidebar page (`G N`) with borderless auto-saving writing canvas.
- **Analytics Command Deck** (`radar-storage`, `radar-desktop`, `#17` / `#53`): New **Analytics** view (`G A`) redesigned into a tabbed deck (`Overview`, `Market`, `Profiles`) with time-range, marketplace, matched-only, and collapsible multi-select profile filters.
- **Multi-select filter popovers & 3-step Filter Profile wizard** (`radar-desktop`): Shared monochrome popover primitives across **Inbox**, **Bookmarked**, **Applications**, **Tracked**, and **Analytics**; multi-select left-sidebar `Sources` filtering; and a compact 3-step **Filter Profile** wizard (`Scope`, `Keywords`, `Limits & Review`) with live match preview.
- **Live job tracking & detail refresh** (`radar-core`, `radar-storage`, `radar-server`, `radar-desktop`, `#18`, `#29`): Tracked job endpoints, SSE replay/cursor handling, `Active [x/25]` / `Stopped` tabs, vertical change-history timeline, coalesced notifications, priority Moli gate, and on-demand `Refresh details` with cooldowns and non-destructive merge.
- **Full-archive FTS5 search, new-jobs banner & coverage warnings** (`radar-core`, `radar-storage`, `radar-server`, `radar-desktop`, `#25`, `#27`, `#34`): Normalized FTS5 trigram search across Inbox/Bookmarked/Applications, deferred live Inbox arrival banner (`#55`), coverage-gap detection with HTTP 202 block handling, outage grace, and sanitized health report export.
- **Automated proposal sync & Prefill workflow** (`radar-core`, `radar-storage`, `radar-desktop`, `extension/`, `#13`, `#14`, `#16`, `#19`, `#32`, `#46`): Read-only `auth_fetch` proposal sync across Mostaql, Khamsat, Nafezly, and Kafiil with quota tracking, parallel browser sync, and launched-tab cleanup; **Prefill** with live pricing formula + **Calculate** button, Kafiil enabled, DOM min/max clamping, and 30s notification **Prefill** action; and `extension/` migration to `pnpm`.
- **Scoring, personas, private notes, unsaved guard & backups** (`radar-core`, `radar-storage`, `radar-server`, `radar-desktop`, `#21`, `#23`, `#28`, `#30`, `#31`, `#35`): Client-metric scoring & ranked Drafts queue, freelancer Personas CRUD with per-draft picker, shared `jobs.notes` single source of truth with debounced auto-save and quit/unsaved-changes guards, versioned settings export/import, `VACUUM INTO` backups, safe cleanup, and server `POST /backup/export`.
- **Rich job metadata & per-platform alert mute** (`radar-core`, `radar-storage`, `radar-desktop`, `#24`, `#26`): Recurring/contract types, non-USD budgets, durations, status/client metrics, nullable `posted_at`, Cairo DST helpers, updated live parsers for all four marketplaces, and per-platform alert mute toggles.

### Changed
- **Settings, Propose & monochrome theme consistency** (`radar-desktop`): Redesigned **Settings** tabs with proportional modal sizing and instant-save rows, simplified **Prefill** settings to single-control groups, renamed `Radar server` → `Remote`, unified the compact **Propose** modal with OpenCode-style inline provider select, moved **Prefill** to the far right in Drafts, shared `tab_pill` badges across subpages, set UI zoom to `1.25`, moved coverage warnings to toasts, and replaced custom blue selection accents with monochrome OpenCode tokens.
- **Naming & schema alignment**: Renamed `Quick Apply` → `Prefill` (v12→v13 migration), `past_proposal_ids` → `style_example_ids` (v14→v15 migration), and UI proposal symbols → `applications` (`#44`).

### Fixed
- Fixed Mostaql detail bid counting and baseline event deduplication in live tracking, Notes editor loading when switching jobs, false `ZeroOverlap` warnings after `Idle`/`Disabled`, Applications Drafts top-bar overflow, passive Cloudflare `jsd` false-positive challenges, fragmented WebSocket frame reassembly, and a flaky concurrency lock test.

### Removed
- **SignalR removal**: Fully removed the SignalR client, mode, storage column, tests, and WebSocket client dependencies.
- **Legacy & dead-code cleanup**: Removed unused standing-consent / `assistant_prefill` runtime APIs, tests, and leftovers; removed the **Propose** draft switcher, **Notes** filter pills, inline callout banners, and dead UI/core/storage helpers.

## [0.4.0] - 2026-12-25

Minor release shipping V2 proposal drafting with Direct Gemini API and authenticated loopback WebSocket web bridge (#12 / #43), the MV3 **Radar Companion** browser extension, independent per-platform enable/disable toggles (#11), structured category filtering (#22), integrated client-side window frame (#39), and desktop app icon/installer packaging (#40).

### Added
- **V2 Proposal Drafting (`Propose` composer)** (`radar-core`, `radar-storage`, `radar-desktop`): 20-placeholder prompt rendering with untrusted-marker sanitization and UTF-8-safe 20,000-char truncation, style examples from past proposals (capped at 3), `Applications` view (`Sent` / `Drafts`), auto-save on close with non-empty text, and **Settings → Drafting**.
- **Direct Gemini API mode**: KWallet-backed API key (`gemini-helium`), configurable model/temperature/max output tokens, 45s timeout with no auto-retry, thought-part skipping, block/finish reasons, Test Connection, and one-time privacy confirmation dialog.
- **Loopback WebSocket Bridge & `Radar Companion` MV3 extension** (`extension/`): Authenticated `ws://127.0.0.1:8788` (`protocol_version: 1`, `SecretStore` token, origin pinning), auto-launch of companion browser when closed with explicit `launched_tab` tab reuse so finished chats close cleanly without leftover tabs, support for Claude, ChatGPT, and Gemini (with fast post-stream settle window), clipboard fallbacks, and Chrome + Firefox MV3 builds.
- **Platform toggles, structured categories, CSD frame & installer**: Independent per-platform enable/disable toggles (#11), structured category filtering across all platforms (#22), integrated client-side titlebar (#39), and app icon, `.desktop` entry, and `install.sh` (#40).

## [0.3.1] - 2026-12-23

Patch release fixing `Inbox` / `Unread` / `All` filtering and live `is_matched` re-evaluation, enlarging the Settings and Filter Profile dialogs, aligning the sidebar right axis, and completing an `unslop` visual polish pass across Radar v5 desktop (#8).

### Fixed
- **`Inbox` / `Unread` / `All` rules & live match re-evaluation** (`radar-storage`, `radar-desktop`): Renamed `Others` → `All` and `unread_matched_count` → `unread_inbox_count`. `Inbox`, `Unread`, sidebar badge, and KDE tray badge now filter by `is_matched = 1` when at least one active filter profile exists, and show all non-hidden (or all non-hidden unread) jobs when zero active profiles exist. Creating, editing, toggling, or deleting a filter profile now atomically re-evaluates `is_matched` and `matched_profile_ids_json` across stored jobs without modifying `notification_state` or re-dispatching notifications.
- **Sidebar alignment & search spacing**: Increased vertical spacing under `Filter jobs` from `7px` to `12px` (`12px` outer padding, `4px` pill gap) and aligned filter rows (`28px` height, `16×16` leading dot box, `.pr(8.0)`, `20×20` `⋯` button) so `+`, `⋯`, primary nav counts, and source health dots share one exact vertical axis.
- **Grammar & copy polish**: Fixed `"1 blocks"` pluralization, tray tooltip singular/plural phrasing, and removed trailing periods/ellipses on short UI strings.

### Changed
- **Roomier dialogs**: Enlarged **Settings** dialog (`780×540`, `196px` rail, `240px` server URL field) and **Filter profile** dialog (`660px` wide, full-width platform buttons showing full marketplace names instead of `M M`/`K K`/`N N`/`F F`); both fit unclamped inside `960×620` and `1280×800`.
- **Calm semantic tokens & typography**: Switched success dots/text from neon `k.c.success.icon` (`#25ff18` dark) to OpenCode's `k.c.success.fg` (`#6bd586` dark / `#198b43` light), added `warning_color`/`danger_color` helpers, switched `DETAIL_TITLE` to `16/24` weight `560` with zero negative tracking, sentence-cased `meta_cell` labels, and added leading OpenCode icons to command palette entries.
- **Cleanup**: Removed unused `StorageError::InvalidValue` and `JobListFilter::Others`, and deduplicated the filter row `Menu` builder.

## [0.3.0] - 2026-12-23

Minor release shipping the finalized **Radar v5** desktop UI/UX redesign reusing `rune-kit` and `rune-theme-opencode` components, migrating local SQLite storage to independent job flags, and adding `Auto | Light | Dark` theme persistence.

### Added
- **Modal Settings & Filter Profile dialogs**: Replaced full-page Settings and 3-column Filters editor with a T3 Code–style 2-pane Settings `Dialog` (`Appearance`, `Notifications`, `Server & Sync`, `Sources`, `Storage`) and a compact Filter Profile `Dialog` with a pinned footer showing live `X/Y local jobs match`.
- **Theme mode persistence & `⌘K` command palette**: Added `ThemeMode` (`auto` | `light` | `dark`, defaulting to `auto` following KDE Plasma) persisted in `sync_state`, plus a `⌘K` command palette and single-key reading shortcuts (`J`/`K`, `B`, `P`, `O`, `⌘,`, `⌘N`).
- **Collapsible Filters & card-level actions**: Added collapsible **Filters** section (`+` new profile + per-row `⋯` `Menu` with **Disable/Enable**, **Edit…**, and **Delete** confirmed via `Dialog::alert`), `Inbox` / `Unread` / `Others` pills, **Bookmarked** and **Proposals** views, auto-read on selection, and single-home bottom-left job card actions with Undo `ToastStack`.

### Changed
- **Independent job flags & SQLite migration** (`radar-core`, `radar-storage`): Replaced `TriageStatus` / `Dismissed` with independent `is_read`, `is_bookmarked`, `is_applied`, and `is_hidden` columns on `jobs` (automatically migrating legacy `triage_status` rows while preventing SSE/catch-up sync from re-inserting soft-hidden items).
- **Calmer chrome**: Removed duplicate toolbar/status-bar readouts, dev table-name dumps from Storage, and duplicate detail-header action buttons; reading pane header now keeps only source tile + **`Open`**; sidebar footer keeps `Live · seq N` with an icon-only Settings gear button on the left and Alerts mute bell on the right.

## [0.2.0] - 2026-12-23

Minor release adding on-demand Moli headless fallback, Chrome 149 HTTP/TLS transport updates, server connection UX improvements, scrollable Inbox panes, live relative timestamps, and status bar polish.

### Added
- **On-demand Moli headless fallback for WAF challenges** (`radar-core`): Recovers AWS WAF/Cloudflare challenges via on-demand Moli browser fallback waiting for complete listing markup, importing verified cookies back into `wreq` while rejecting HTTP 200 challenge HTML and HTTP 202 responses, guarded by single-flight locking and process timeout (`0d6991b`, `dbb120b`).

### Fixed
- **Inbox scrolling & Rune `ScrollBar` (#4)** (`586fb0e`): Wrapped the Inbox job list and per-job detail description in native `ScrollSpec` + `rune_kit::ScrollBar` viewports with `.clip_soft(k.radius.lg)` on `inbox-detail-card` so long Arabic/English descriptions and lists scroll cleanly without overlapping tabs, triage footer, or status bar.
- **Live Inbox relative timestamps (#5)** (`cae98b4`): Added Arabic/English `parse_relative_datetime` on ingest anchored to `scraped_at` (preferring relative times over date-only midnight UTC values and falling back to `scraped_at`), and switched Inbox rows to format stored UTC timestamps live via Rune's `Cx::unix_ms()` + `Cx::wake_at_unix()`.
- **Opaque bottom status bar & auto-clearing transient messages (#6)** (`e387fa5`): Added opaque `k.c.layer_01` fill, `.clip_y()` on `workspace-content` above a keyed `status-bar-divider`, proper `.min_w(0.0).shrink().nowrap().truncate()` truncation on `status-bar-message`, and a minimal `StatusTimer` + replaceable `WakeKey` (`Tx::wake_at_key` / `Tx::cancel_wake`) auto-clear after 4 seconds.
- **Four-platform transport & parser hardening**: Updated `WreqTransport` to Chrome 149 with full headers, compression, and redirects (`9a6147b`), updated Khamsat listing URL/parser for `/requests` (`7957d75`), and removed RSS/URL remnants while hardening all four HTML parsers (`24a8e57`).
- **Desktop server connection UX**: Added server URL validation, connection state tracking, stale health clearing, immediate SSE loop restart on URL change, connection badges, error/window callouts, and accurate idle reasons (`f28a84b`, `0b17537`, `52ea488`).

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
