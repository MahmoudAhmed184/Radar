# ADR 0001: Backlog reconciliation for issues #9 through #35

- **Status:** Accepted and implemented (`#9` through `#35` and `#44` shipped in `v0.4.0` and `v0.5.0`), with superseded items noted below.
- **Date:** 2026-12-25 (updated 2026-12-27)
- **Scope:** Backlog `#9` through `#35` and follow-up `#44` on `MahmoudAhmed184/Radar`
- **Current reference:** [docs/specification.md](../specification.md)

## Context

An audit of 27 open issues (`#9` through `#35`) uncovered 11 conflicts and 9 overlapping ownership areas across storage schemas, browser-extension transports, timezone handling, notification semantics, and desktop layout. This ADR records the binding decisions used to ship those issues together and marks items later superseded or removed in `v0.5.0` and PR `#72`.

## Binding decisions

### C1. Companion browser extension bridge (`#12`, `#13`, `#14`, `#16`, `#23`)

**Status:** Shipped in PR `#43` and PR `#46`.

Standardized on one loopback WebSocket bridge inside `radar-desktop` (`ws://127.0.0.1:8788`, `protocol_version: 1`, `2s` auth handshake, `20s` keepalive ping, close codes `4001` and `4002`).

- Rejects empty or non-extension origins and pins the first valid `chrome-extension://` or `moz-extension://` origin in SQLite until reset or token rotation.
- Stores the pairing token exclusively in `SecretStore` slot `dev.radar.desktop.radar-bridge-token`.
- Supports `ai_generate` (with `launched_tab` and `CloseLaunchedTab`), `auth_fetch`, and `autofill_proposal`.
- `extension/` uses `pnpm` (`pnpm@12.30.1`, `pnpm-lock.yaml`, CI checks in `extension-suite`).
- Exact `auth_fetch` read-only HTTPS GET prefix allowlists (kept identical in `crates/radar-core/src/bridge_protocol.rs` and `extension/src/entities/marketplace/hosts.ts`):
	- `mostaql.com`: `/`, `/dashboard/bids`, `/project/`, `/projects`, `/u/`
	- `khamsat.com`: `/user/`, `/requests`
	- `nafezly.com`: `/`, `/project/`, `/projects`, `/u/`, `/my/`, `/deals/`
	- `kafiil.com`: `/u/`, `/user/`, `/project/`, `/projects`
- Dropped legacy proposals: port `47321`, HTTP port `47831`, plaintext token files, and Chrome Native Messaging.

### C2. Manual submission and standing consent (`#12`, `#14`, `#16`, `#19`, `#23`, `#32`, `#33`)

**Status:** Partially superseded.

- Manual form submission remains mandatory across all marketplaces. Unattended `submit_proposal`, `CURRENT_RISK_ACK_VERSION`, and `submission_locks` stay dropped.
- **Superseded and removed:** `#33` standing consent (`ai_standing_consent`, `consent_store.rs`, and `assistant_prefill` runtime APIs) was removed after `v0.5.0` cleanup commits and PR `#72`. Proposal drafting runs interactively in **Propose**, and **Prefill** applies templates or existing drafts for manual review.

### C3. Split `default_templates` and `prompt_templates` (`#12`, `#16`, `#19`, `#21`, `#23`, `#31`)

**Status:** Active.

- `default_templates` stores static plain-text **Prefill** proposals (`is_default`, `normalized_category`, partial unique indexes, no placeholder interpolation).
- `prompt_templates` stores AI prompt templates with `{placeholder}` interpolation and optional `system_prompt_id`.
- **Prefill** resolves `default_templates` through `normalized_category`, falling back to `is_default = 1`.

### C4. Drop `past_proposals` and auto-detect `Sent` applications (`#12`, `#13`, `#23`)

**Status:** Active, updated by PR `#72`.

- Legacy `past_proposals` was dropped in `v2` in favor of `proposals`.
- `Sent` entries come strictly from `#14` `auth_fetch` sync. Manual bid creation, editing synced bodies, `P` (`Mark Applied`), and manual `Mark Sent` fallback are dropped.
- Unused manual proposal CRUD (`get_proposal`, `create_proposal`, `link_proposal_to_job`, `delete_proposal`) was removed from `DesktopStore` in PR `#72`.
- Local metadata (`is_pinned`, `outcome`, `notes`, `is_hidden`) and draft deletion remain supported. `jobs.is_applied` derives from `EXISTS(SELECT 1 FROM proposals WHERE job_id = jobs.id)`.

### C5. Notification Prefill and platform capability gate (`#14`, `#16`, `#19`, `#32`)

**Status:** Active (`#48` tracks remaining Khamsat live form verification).

- Clicking **Prefill** on a notification keeps Radar in the tray, marks the job read, refreshes the badge, and sends `bid_usd` and `delivery_days` over the bridge.
- Mostaql, Nafezly (verified on project `60652` in PR `#60`), and Kafiil (verified on project `26974`) have verified live form selectors. Khamsat live form verification remains open in `#48`.
- Draft lookup order is `queued`, then `final`, then `draft`, then `default_templates`. Bridge errors trigger actionable notifications or toasts.

### C6. Nullable `jobs.posted_at` (`#15`, `#17`, `#24`)

**Status:** Active (SignalR clause removed).

- `jobs.posted_at` stays `NULL` when unparseable. Never copy `scraped_at` into `posted_at`.
- Stored timestamps use fixed-width UTC `YYYY-MM-DDTHH:MM:SSZ`.
- Effective-posted index uses `COALESCE(posted_at, scraped_at)`.
- **Removed:** the former SignalR ingestion rule was dropped with SignalR in PR `#71`.

### C7. Timezones (`#15`, `#17`, `#18`, `#23`)

**Status:** Active.

- Scrape windows, quiet hours, and daily caps use `chrono_tz::Africa::Cairo` and label UI times as Cairo time.
- **Analytics** stays on an isolated fixed `UTC+2` helper so DST changes do not shift chart buckets.

### C8. Private job notes save model (`#30`, `#35`)

**Status:** Active.

- `jobs.notes` auto-saves `600 ms` after typing stops and flushes immediately on blur, selection change, `Ctrl+Enter`, and quit.
- Inline status shows `Unsaved`, `Saving…`, `Saved`, or `Save failed` with **Retry**.

### C9. Unified Applications and Settings layout (`#12` through `#33`, `#44`, PR `#71`)

**Status:** Updated by `#44` (closed) and PR `#71`.

- **Applications** sidebar view uses two tabs: **Sent** and **Drafts**. UI symbols were renamed from `proposals` to `applications` in `#44` (PR `#45`); SQLite keeps `proposals` and `proposal_sync_state`.
- **Superseded Settings tab layout:** the earlier 7-tab plan (**Templates**, **Drafting**) was replaced in PR `#71` with 8 instant-save tabs:
	1. **Appearance**
	2. **Notifications**
	3. **Sources**
	4. **Server** (`Remote` or `Local`)
	5. **Storage**
	6. **Connections** (default drafting mode, Gemini API, browser bridge)
	7. **Prompts** (prompt templates, system prompts, personas)
	8. **Prefill** (static templates, bid defaults, scoring policy, client screening, safety limits, preferences, Mostaql quota, decision history)

### C10. Notification icon ordering (`#10`, `#20`)

**Status:** Complete. `#20` landed before `#10`, and `main.rs` registers `.icon_name(APP_ID)` (`"dev.radar.desktop"`).

### C11. `proposals.notes` single source of truth (`#13`, `#30`)

**Status:** Active.

- When `proposals.job_id IS NOT NULL`, Radar reads and writes `jobs.notes` and keeps `proposals.notes = NULL`.
- Merging a non-empty unlinked proposal note into a non-empty job note appends `"\n\n---\n"` plus the proposal note unless it is already present.

## Key schema notes

- Current schema versions are `DesktopStore` `PRAGMA user_version = 20` and `ServerStore` `PRAGMA user_version = 5` (see [docs/specification.md](../specification.md) for the full table list and migration milestones).
- Base `drafts` DDL lives in [crates/radar-storage/src/desktop_store.rs](../../crates/radar-storage/src/desktop_store.rs). `drafts.past_proposal_ids_json` was renamed to `style_example_ids_json` in `v14 -> v15`.
- `platform_preferences` (`enabled`, `alerts_muted`) is separate from mode-scoped `local_scraper_state` (`mode` is `'radar'` or `'local'`).
- **Removed:** SignalR mode, `signalr_server_url`, and WebSocket client dependencies (`axum/ws`, `wreq/ws`) were removed in PR `#71` (`v18 -> v19`).
- **Removed:** `consent_store.rs` and `ai_standing_consent` were removed in PR `#72`. `migrate_v17_to_v18` in `crates/radar-storage/src/proposal_store.rs` only adds `ai_settings.gemini_base_url` and sets `user_version = 18`.
- `SettingsExport` omits credentials, `SecretStore` slots, cookies, pairing state, `server_base_url`, window geometry, and `proposal_sync_state`.
- Single-key reading shortcuts block `J`, `K`, `B`, `O`, `A`, `T`, and `N` whenever an overlay, menu, dialog, or text input is active.

## Outcome

All 27 reconciled backlog issues (`#9` through `#35`) and the UI rename follow-up (`#44`) are closed and merged. Remaining open work from this backlog is live Khamsat bid form selector verification tracked in `#48`.
