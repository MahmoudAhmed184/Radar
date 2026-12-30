# Changelog

All notable changes to Radar are recorded in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-30

First stable release of Radar under a proprietary All Rights Reserved license, featuring cross-platform desktop clients (Linux, macOS, Windows on `x86_64` and `aarch64`), headless Axum `radar-server`, Chrome/Firefox MV3 companion extension, and Ed25519-signed self-updates.

## [0.1.0-alpha.1] - 2026-12-30

Initial alpha release of Radar under a proprietary All Rights Reserved license, with cross-platform desktop builds, headless server, companion extension, and signed self-update pipeline.

## [0.8.0] - 2026-12-30

Settings redesign with 25 per-feature tabs and a 4-step Apply Rule wizard, split independent workflow pause switches, Apply Rules, Propose with AI, guarded auto-submit and auto-apply on arrival, optional model score checks, RSS polling fallback, SQLite keyset pagination, and advanced tuning controls.

### Added
- **Settings redesign & 4-step Apply Rule wizard (`#195`)**:
  - Reorganized Settings into 25 focused tabs across Marketplaces, Models, Workflow, Connections, and footer sections, with one setting per row and no duplicate controls.
  - Added a 4-step New Apply Rule wizard (`Basics`, `Match`, `Overrides`, `Review`), inline `Advanced` disclosures inside parent cards, and automatic saving on input changes.
  - Split `apply_policies.global_paused` into 4 independent pause switches (`job scoring`, `draft regeneration`, `prefill handoff`, `auto-apply on arrival`) migrated safely from existing databases (schema `v43`).
  - Placed `Detect from connected accounts` solely under `Profile` (`Connected accounts`), moved `Score check` and `Profile` out of `Scoring`, consolidated per-site controls into `Platforms`, and relocated `Updates` to `About`, tracked-job tuning to `Tracked`, search limit to `Inbox`, note auto-save delay to `General`, and logs to `Activity`.
- **Apply Rules & automation (`#63`, `#165`, `#166`, `#167`)**:
  - Added ordered Apply Rules with unified `Apply` split button, `Propose with AI` off-UI workflow with inline progress and fallback handling, and notification Prefill (`v40`).
  - Added opt-in guarded auto-submit on Apply click with bridge v2 selector verification, CAPTCHA guards, and no-replay protection (`v41`).
  - Added opt-in auto-apply on arrival coordinator with Stage 1 screening gates, Skip blocking, confirmation dialogs, and automation badges (`v42`).
- **Optional score checks & Inbox performance (`#145`, `#148`, `#96`, `#82`, `#80`, `#81`, `#86`, `#88`)**:
  - Added optional Decisions API and bridge-based score refinement with privacy gates and rule-only fallback (`v39`).
  - Backed Inbox counts, tabs, and lists with SQLite keyset pagination and virtual-column covering indexes (`v38`).
  - Added RSS primary and fallback polling with separate conditional headers (`#82`), Kafiil bounded catch-up and Khamsat 24h freshness gate (`#80`), Mostaql comms confidence classification (`#81`), parsed client details in the Inspector (`#86`), live `PrefillFormLimits` with Mostaql `$25` bid floor (`#88`), and clamped Advanced tuning (`#96`).

### Fixed & Changed
- Stopped Settings `Search` input from autofocusing or stealing focus on open, tab switch, or inline `Advanced` toggle (`#195`).
- Removed concept-mockup header badges (`Moved from Scoring`, `Moved from Sources`, `Rules only`, `6 tabs to 1`) and unused tuning reset helpers (`#195`).
- Handled SSE resync events with chunk read timeouts and TCP keepalive (`#99`), replaced `eventsource-stream` with a BOM-safe parser (`RUSTSEC-2026-0733`), and updated `zbus`/`zvariant` (`RUSTSEC-2026-0740`/`0741`).
- Enforced single authoritative caps for active projects and style examples, validated bridge port against `0` and `8787`, and added a live-reloading bridge supervisor (`#93`).
- Ignored non-owner Mostaql profile and portfolio links (`#114`), persisted `request_id` in `update_draft`, and scheduled delayed proposal sync after notification Prefill.

## [0.7.0] - 2026-12-29

Cross-platform desktop builds (Linux, macOS, Windows on `x86_64` and `aarch64`), cryptographic in-app self-updates backed by a Cloudflare Worker + D1 metadata service, automated signed release pipelines, scheduled backups and corruption recovery, quality scoring badges, client profile enrichment, and Companion extension store packaging.

### Added
- **Cross-platform desktop & release pipelines (`#108`)**:
  - Native builds across Linux (`x86_64`, `aarch64`, glibc 2.31 ceiling), macOS (`aarch64`, `x86_64` with Rosetta 2 smoke checks), and Windows (`x86_64`, `aarch64`).
  - Native packages: `.AppImage` + `.AppImage.zsync`, `.deb`, `.rpm`, `.tar.gz`, `.tar.zst`, `.dmg`, `.app.zip`, `-setup.exe`, portable `.zip`, headless glibc 2.31 `radar-server` (`x86_64`/`aarch64`), and Chrome/Firefox MV3 extension archives.
  - Added `tools/radar-release-tool` for deterministic `.tar.zst` packing, `rnpatch-v1` binary delta generation (`<75%` cutoff, `to_sha256` verification), and smoke DB seeding; packaged headless `--smoke-check` verification on every target; `--require-digests` trust boundaries across build/sign/publish jobs; Ed25519-signed `latest.json` (`schema: 1`) via `rune-update-sign`; GitHub Actions OIDC publish to `services/update`; and optional AUR `radar-desktop-bin` workflow.
- **In-app self-updater & update metadata service (`#107`)**: wired `rune-update` with embedded Ed25519 verification keys, monotonic sequence anti-rollback, quit-to-apply supervisor handoff, Settings **Updates** tab, Cloudflare Worker + D1 `services/update`, and zero-rate-limit GitHub Releases fallback.
- **Scheduled backups, restore & startup recovery (`#84`)**: added scheduled SQLite backups, validated in-app restore, and automatic corruption quarantine on startup.
- **Quality tiers & alerts (`#64`)**: added Inbox quality badges, tooltips, tier filtering/sorting, and low-quality alert muting.
- **Client profiles, account auto-detect & rich metadata (`#79`, `#85`, `#89`, `#90`)**: added `ClientProfileParser`, verified `auth_fetch` sync routes, account auto-detect confirmation dialog, 50+ lower-bound bid rendering, attachments/deal metrics, and private HTTP `403` vs WAF block distinction.
- **16-tab Settings, per-feature models & retention (`#95`)**: reorganized Settings into 16 tabs with per-feature AI model configs, preferred browser selection, Cairo analytics timezone, and server `PUT /config/retention` dynamic pruning.
- **Companion extension store pipeline**: added Firefox `data_collection_permissions`, WXT zip packaging, store metadata/assets, and automated Firefox AMO / Chrome Web Store publishing.
- **CI & dependency hygiene**: added `cargo-deny`, Renovate, SHA-pinned GitHub Actions, `LICENSE`, and Rust `1.101` / Node `24` toolchain updates.

### Fixed
- Fixed graceful `SIGTERM` SSE stream shutdown on `radar-server` and `PriorityGate` cancellation deadlocks.
- Fixed loopback bridge reconnect/rotation races, extension autofill locking, Nafezly logged-out detection, and pre-persona v1 settings import.
- Fixed Gemini base URL forwarding, decision cache invalidation, Propose scroll overflow, and unread tab auto-read visibility.

## [0.6.1] - 2026-12-27

Zero-motion desktop and extension polish plus calmer **Filter Profile** modal surfaces.

### Changed
- **`radar-desktop` UI**: disabled all app-level springs, transitions, pane/peek fades, toast transitions, and spinner loaders; pinned `kit()` and `SidebarPeek` to `Spring::NONE` / `Anim::INSTANT` with global `reduced_motion(true)`.
- **Filter Profile modal & filter controls**: aligned marketplace cards, category tiles, step-3 preview card, stepper bar, switch cards, `popover_seg_kit`, and filter popover footers with `Settings` and `Composer` (`page` / `bg_base`, `0.5px` borders, subtle active fills, and monochrome check badges).
- **`extension`**: switched autofill `scrollIntoView` from `smooth` to `instant`.

### Removed
- Removed the redundant **Reduce motion** setting (`reduce_motion` state field, Settings switch, and search keywords).

## [0.6.0] - 2026-12-27

Cleanup, performance, and release-packaging pass across all four Rust crates and the companion extension.

### Changed
- **`radar-core`**: cut multi-MiB HTTP body copies, repeated parser scans, and hot-path allocations. Compiled anti-bot and soft-404 marker checks into single-pass regexes. Folded `consent.rs` into `gemini.rs`, deduplicated helpers, and dropped unused shims and gates.
- **`radar-storage`**: replaced multi-pass analytics and cleanup scans with single-pass queries, moved top-N filtering into SQL, added `prepare_cached` and zero-allocation row mappers, and added desktop schema `v20` indexes (`idx_proposals_job_id`, `idx_drafts_job_id`, `idx_drafts_platform_status_updated`, `idx_jobs_scraped_at`, `idx_jobs_visible_posted`, `idx_jobs_noncanonical_ts`).
- **`radar-server`**: removed SSE replay N+1 queries, repeated poll re-reads, duplicate transactions, and chunked `spawn_blocking` overhead.
- **`radar-desktop` runtime**: switched background updates to domain-scoped wakes, windowless deferral, and reactive idle loops. Moved KWallet and Secret Service IPC off UI paths.
- **`radar-desktop` UI**: virtualized **Inbox**, **Applications**, and **Drafts** lists, cached `Kit` and tray icons, skipped layout for collapsed inspector panels, built filter popovers lazily, shared `rune-kit` components across views, and removed dead refresh arms.
- **Dependencies and build profiles**: disabled unused `rune/layer-effects`, `rune/svg`, and `rune-kit/extra-widgets`. Kept `radar-desktop` `devtools` enabled for debug `--snap` and `--tree` runs, and enabled `panic = "abort"` in release builds.
- **Release packaging**: added Chrome and Firefox MV3 **Radar Companion** `.zip` bundles (with SHA-256 checksums) to the tagged release workflow.

### Fixed
- Fixed `meter_bar` width handling and **Applications** filter bar overflow.
- Keyed the three **Filter Profile** wizard steps (`ff-scope-body`, `ff-keywords-body`, `ff-limits-body`), disabled wizard step motion with `Spring::NONE` and cached `still_kit`, and removed `SidebarRow` spring lag on sidebar **Sources** platform rows.
- Applied `tx.settle()` and `Spring::NONE` when filtering **Inbox** from sidebar **Sources** rows so filtered job cards snap with zero lag or reflow animation.

### Removed
- Removed manual proposal CRUD methods (`get_proposal`, `create_proposal`, `link_proposal_to_job`, `delete_proposal`) from `DesktopStore`.
- Removed public `WreqTransport::import_netscape_cookies` (internal `import_netscape_cookies_into` remains).
- Removed `DesktopEngine::spawn_local_fallback_loops`.
- Removed `crates/radar-storage/src/consent_store.rs` and the `ai_standing_consent` table. Updated `migrate_v17_to_v18` in `crates/radar-storage/src/proposal_store.rs` so it only adds `ai_settings.gemini_base_url` and sets `user_version = 18`.

## [0.5.0] - 2026-12-27

Major feature and UI release shipping the monochrome OpenCode desktop workspace (**Inbox**, **Applications**, **Notes**, **Tracked**, **Analytics**, **Settings**, and a 3-step **Filter Profile** wizard), live job tracking, FTS5 search, automated multi-platform proposal sync, **Prefill** pricing defaults, scoring and personas, settings transfer, and SignalR removal.

### Added
- **Split Inspector workspace and Notes page** (`radar-desktop`): added Split Inspector across **Inbox**, **Applications**, and **Tracked** with hover card actions, a right-rail inspector toggle, a sticky-note popover (`N`), and a **Notes** sidebar page with auto-save.
- **Analytics Command Deck** (`radar-storage`, `radar-desktop`, `#17`, `#53`): added the tabbed **Analytics** view (**Overview**, **Market**, **Profiles**) with time-range, marketplace, matched-only, and collapsible multi-select profile filters.
- **Multi-select filter popovers and 3-step Filter Profile wizard** (`radar-desktop`): added shared filter popovers across **Inbox**, **Bookmarked**, **Applications**, **Tracked**, and **Analytics**; multi-select sidebar **Sources** filtering; and a 3-step **Filter Profile** wizard (**Scope**, **Keywords**, **Limits & Review**) with live match preview.
- **Live job tracking and detail refresh** (`radar-core`, `radar-storage`, `radar-server`, `radar-desktop`, `#18`, `#29`): added tracked job routes, SSE replay and cursor handling, **Active** (capped at 25) and **Stopped** tabs, a vertical change timeline, coalesced notifications, a priority `moli` gate, and on-demand **Refresh details** with cooldowns and non-destructive merge.
- **FTS5 search, deferred arrivals, and coverage warnings** (`radar-core`, `radar-storage`, `radar-server`, `radar-desktop`, `#25`, `#27`, `#34`): added normalized FTS5 trigram search, a deferred **Inbox** arrival banner (`#55`), coverage-gap detection with HTTP `202` block handling, outage grace, and sanitized health report export.
- **Automated proposal sync and Prefill** (`radar-core`, `radar-storage`, `radar-desktop`, `extension/`, `#13`, `#14`, `#16`, `#19`, `#32`, `#46`): added read-only `auth_fetch` proposal sync across all four marketplaces with quota tracking and launched-tab cleanup; **Prefill** with live pricing formula, **Calculate** button, Kafiil enabled, DOM min/max clamping, and a 30-second notification **Prefill** action; and migrated `extension/` to `pnpm`.
- **Scoring, personas, private notes, unsaved guard, and backups** (`radar-core`, `radar-storage`, `radar-server`, `radar-desktop`, `#21`, `#23`, `#28`, `#30`, `#31`, `#35`): added client-metric scoring and ranked **Drafts** queue, freelancer personas CRUD, shared `jobs.notes` with debounced auto-save and unsaved guards, versioned settings export and import, `VACUUM INTO` backups, safe cleanup, and server `POST /backup/export`.
- **Rich job metadata and per-platform alert mute** (`radar-core`, `radar-storage`, `radar-desktop`, `#24`, `#26`): added recurring and contract types, non-USD budgets, durations, status and client metrics, nullable `posted_at`, Cairo DST helpers, updated parsers for all four marketplaces, and per-platform alert mute toggles.

### Changed
- **Settings, Propose, and monochrome theme** (`radar-desktop`): redesigned **Settings** into 8 tabs with proportional modal sizing and instant-save rows, simplified **Prefill** settings, renamed the `Radar server` mode label to **Remote**, unified the **Propose** modal with an inline provider select, moved **Prefill** to the far right in **Drafts**, shared `tab_pill` badges, set UI zoom to `1.25`, moved coverage warnings to toasts, and switched selection accents to monochrome OpenCode tokens.
- **Naming and schema alignment**: renamed `Quick Apply` to `Prefill` (`v12` to `v13` migration), `past_proposal_ids_json` to `style_example_ids_json` (`v14` to `v15` migration), and UI proposal symbols to `applications` (`#44`).

### Fixed
- Fixed Mostaql detail bid counting and baseline event deduplication in live tracking, **Notes** editor loading when switching jobs, false `ZeroOverlap` warnings after `Idle` or `Disabled`, **Applications** **Drafts** top-bar overflow, passive Cloudflare `jsd` false positives, fragmented WebSocket frame reassembly, and a flaky concurrency lock test.

### Removed
- **SignalR removal**: removed the SignalR client, mode, storage column, tests, and WebSocket client dependencies (PR `#71`).
- **Legacy cleanup**: removed standing-consent and `assistant_prefill` runtime APIs, tests, and leftovers; removed the **Propose** draft switcher, **Notes** filter pills, inline callout banners, and dead UI, core, and storage helpers.

## [0.4.0] - 2026-12-25

Minor release shipping V2 proposal drafting with Direct Gemini API and authenticated loopback WebSocket bridge (`#12`, `#43`), the MV3 **Radar Companion** extension, per-platform enable and disable toggles (`#11`), structured category filtering (`#22`), an integrated window frame (`#39`), and app icon and installer packaging (`#40`).

### Added
- **V2 Proposal Drafting (`Propose` composer)** (`radar-core`, `radar-storage`, `radar-desktop`): 20-placeholder prompt rendering with marker sanitization and UTF-8-safe 20,000-char truncation, up to 3 style examples from past proposals, **Applications** view (**Sent** and **Drafts**), auto-save on close when non-empty, and the former **Drafting** settings tab (later split into **Connections**, **Prompts**, and **Prefill** in `v0.5.0`).
- **Direct Gemini API mode**: KWallet-backed API key (`gemini-helium`), configurable model, temperature, and max output tokens, 45-second timeout with no auto-retry, thought-part skipping, block and finish reasons, Test Connection, and one-time privacy confirmation dialog.
- **Loopback WebSocket bridge and companion extension** (`extension/`): authenticated `ws://127.0.0.1:8788` (`protocol_version: 1`, `SecretStore` token, origin pinning), auto-launch of the companion browser with `launched_tab` reuse, support for Claude, ChatGPT, and Gemini, clipboard fallbacks, and Chrome and Firefox MV3 builds.
- **Platform toggles, structured categories, window frame, and installer**: independent per-platform enable and disable toggles (`#11`), structured category filtering (`#22`), integrated client-side titlebar (`#39`), and app icon, `.desktop` entry, and `install.sh` (`#40`).

## [0.3.1] - 2026-12-23

Patch release fixing **Inbox**, **Unread**, and **All** filtering and live `is_matched` re-evaluation, enlarging **Settings** and **Filter Profile** dialogs, aligning the sidebar right axis, and polishing copy (`#8`).

### Fixed
- **Inbox, Unread, and All rules plus live match re-evaluation** (`radar-storage`, `radar-desktop`): renamed `Others` to `All` and `unread_matched_count` to `unread_inbox_count`. Filtered **Inbox**, **Unread**, sidebar badge, and tray badge by `is_matched = 1` when any active profile exists. Editing profiles re-evaluated `is_matched` and `matched_profile_ids_json` atomically without changing `notification_state`.
- **Sidebar alignment and search spacing**: increased vertical spacing under `Filter jobs` from `7px` to `12px` and aligned filter row heights and trailing icons on one vertical axis.
- **Grammar and copy**: fixed `"1 blocks"` pluralization, tray tooltip phrasing, and trailing periods or ellipses on short UI strings.

### Changed
- **Roomier dialogs**: enlarged **Settings** (`780x540`, `196px` rail, `240px` server URL field) and **Filter profile** (`660px` wide, full marketplace names).
- **Semantic tokens and typography**: switched success tokens to OpenCode `k.c.success.fg`, added `warning_color` and `danger_color`, switched `DETAIL_TITLE` to `16/24` weight `560`, sentence-cased `meta_cell` labels, and added icons to command palette entries.
- **Cleanup**: removed unused `StorageError::InvalidValue` and `JobListFilter::Others`, and deduplicated the filter row menu builder.

## [0.3.0] - 2026-12-23

Minor release shipping the Radar v5 desktop redesign with `rune-kit` and `rune-theme-opencode`, migrating desktop SQLite to independent job flags, and adding `Auto`, `Light`, and `Dark` theme persistence.

### Added
- **Modal Settings and Filter Profile dialogs**: replaced full-page settings and the 3-column filters editor with modal dialogs and a live `X/Y local jobs match` preview.
- **Theme persistence and command palette**: added `ThemeMode` (`auto`, `light`, `dark`) in `sync_state`, `Command+K` palette, and single-key reading shortcuts (`J`, `K`, `B`, `P`, `O`, `Command+,`, `Command+N`). Note `P` was removed in `v0.4.0`.
- **Collapsible Filters and card actions**: added collapsible **Filters** with a row menu (**Disable**, **Enable**, **Edit**, **Delete**), **Inbox**, **Unread**, and **Others** pills, **Bookmarked** and **Proposals** views, auto-read on selection, and card actions with Undo toasts.

### Changed
- **Independent job flags** (`radar-core`, `radar-storage`): replaced `TriageStatus` and `Dismissed` with `is_read`, `is_bookmarked`, `is_applied`, and `is_hidden`.
- **Calmer chrome**: removed duplicate toolbar readouts, raw table-name dumps from **Storage**, and duplicate detail-header buttons.

## [0.2.0] - 2026-12-23

Minor release adding on-demand `moli` browser fallback, Chrome 149 HTTP/TLS transport updates, server connection UX improvements, scrollable **Inbox** panes, live relative timestamps, and status bar fixes.

### Added
- **On-demand `moli` browser fallback** (`radar-core`): recovers AWS WAF and Cloudflare challenges by waiting for listing markup and importing verified cookies into `wreq` while rejecting challenge HTML and HTTP `202` responses, with single-flight locking and process timeout.

### Fixed
- **Inbox scrolling and `ScrollBar` (`#4`)**: wrapped the **Inbox** job list and detail description in `ScrollSpec` and `rune_kit::ScrollBar` viewports with `.clip_soft(k.radius.lg)`.
- **Live relative timestamps (`#5`)**: added Arabic and English `parse_relative_datetime` on ingest anchored to `scraped_at` and live formatting via `Cx::unix_ms()` and `Cx::wake_at_unix()`.
- **Opaque status bar and auto-clear (`#6`)**: added opaque `k.c.layer_01` fill, `.clip_y()` on `workspace-content`, truncation on `status-bar-message`, and a 4-second auto-clear timer.
- **Transport and parser hardening**: updated `WreqTransport` to Chrome 149, switched Khamsat listing URL and parser to `/requests`, and removed RSS remnants.
- **Server connection UX**: added URL validation, connection state tracking, stale health clearing, immediate SSE restart on URL change, and accurate idle reasons.

## [0.1.1] - 2026-12-23

Patch release fixing a startup panic in the non-headless `radar-desktop` binary.

### Fixed
- **Startup panic without an entered Tokio runtime**: updated `DesktopEngine::spawn_local_fallback_loops` (removed in Unreleased) to accept an explicit `handle: &tokio::runtime::Handle` and call `handle.spawn(...)` instead of bare `tokio::spawn(...)`.
- **Regression coverage**: added `spawn_local_fallback_loops_works_without_ambient_tokio_runtime` (removed in Unreleased with the function).

## [0.1.0] - 2026-12-22

First v1 release of Radar for Mostaql, Khamsat (`community/requests`), Nafezly, and Kafiil with a headless server and a native Rune desktop client for CachyOS on KDE Plasma.

### Changed and improved
- **OpenCode Rune UI redesign**: adopted `rune-theme-opencode` and replaced custom markup with `rune-kit` components across **Inbox**, **Filters**, the former **Settings** view, and the sidebar.
- **Collapsible sidebar**: added `SplitView` collapsible sidebar with persisted `sidebar_collapsed` state.
- **Layout alignment**: aligned 8 sidebar trailing indicators on one axis, renamed `"Settings & Health"` to `"Settings"`, and wrapped **Settings** in a `ScrollBar` viewport.
- **CI and release pipeline**: added Rune codegen settings, restricted fixture `<script>` checks to `.html` files, and updated `release.yml` to source release notes from `CHANGELOG.md`.

### Known platform notes
- **Kafiil**: returned HTTP `200` over plain `wreq 0.16.5` (`Profile::Chrome136`) in the Dec 22, 2026 probe.
- **Mostaql** and **Khamsat**: returned AWS WAF HTTP `202` (`x-amzn-waf-action: challenge`) from the probe VM.
- **Nafezly**: returned Cloudflare HTTP `403` (`cf-mitigated: challenge`) from the probe VM.
- At the time of `v0.1.0`, Radar excluded headless browsers; `v0.2.0` added optional on-demand `moli` fallback.

## [0.1.0-alpha.1] - 2026-12-22

First v1 alpha pre-release of Radar as a Rust 2024 workspace on `rustc 1.100.0`.

### Added
- **`radar-core`**: domain models, `HttpTransport`, `Clock`, and `NotificationTraySink` traits, `WreqTransport` (`wreq 0.16.5` and `wreq-util 0.2.1`, `Profile::Chrome136`), Arabic and English normalization, EET schedule helpers, 30 to 45 second jittered polling, backoff, filter engine, isolated `scraper 0.29.0` parsers, and two-stage `ScraperEngine`.
- **`radar-storage`**: SQLite WAL stores (`rusqlite 0.44.0`, bundled) with monotonic `seq_id`, `(platform, external_id)` deduplication, desktop cursor, filter profiles, quiet hours, local fallback telemetry, and reserved tables (`past_proposals`, later dropped in `v0.4.0`, plus `default_templates`, `system_prompts`, and `drafts`).
- **`radar-server`**: headless Axum `0.8.9` sync, SSE, and control server enforcing Tailscale-only IP binding.
- **`radar-desktop`**: native KDE Plasma client on pinned `anomalyco/rune` (`c0c6c65f1516458136389c8c93b66e73a67eea2a`) with `App::keep_running()`, `App::release_gpu_when_closed()`, `--minimized` start, `StatusNotifierItem` badge, `org.freedesktop.Notifications` click routing, KWallet via `rune::credentials`, and the three v1 views (**Inbox**, **Filters**, **Settings & Health**).
- **CI and deployment**: `rust-toolchain.toml`, `.config/nextest.toml`, `.cargo/config.toml`, strict workspace lints, `deploy/systemd/` units, and `.github/workflows/` (`ci.yml`, `build-server.yml`, `release.yml`).
