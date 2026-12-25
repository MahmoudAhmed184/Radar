# ADR 0001: Backlog Reconciliation for Issues #9–#35

- **Status:** Accepted (updated post-`v0.4.0` to match shipped PR `#43` and reconciled `#13`–`#35`)
- **Date:** 2026-12-25
- **Scope:** Backlog `#9`–`#35` on `MahmoudAhmed184/Radar` (reflecting `v0.4.0` shipped state for `#9`, `#10`, `#11`, `#12`, `#20`, `#22`)
- **Amends:** [`docs/specification.md`](../specification.md) (V2 bridge, proposal storage, timezone, and assisted-apply boundaries)

## Context

An audit of all 27 open spec issues (`#9`–`#35`) uncovered 11 direct conflicts, 9 duplicate-ownership overlaps, and several missing cross-references across storage schemas, companion-extension transports, timezone handling, notification semantics, and desktop information architecture. Implementing issues independently without reconciliation would create incompatible bridges, conflicting migrations on `default_templates` / `past_proposals` / `drafts` / `local_fallback_config`, silent data regressions on `jobs.posted_at` and FTS5, and broken UI layouts at `960x620`.

This ADR establishes the single binding design across all 27 issues.

---

## Binding Decisions

### C1. Companion Browser Extension Bridge (`#12`, `#13`, `#14`, `#16`, `#23`)

Standardize on **`#14`**: a single loopback WebSocket bridge inside `radar-desktop`. **Base bridge, MV3 extension shell, and `ai_generate` shipped in `v0.4.0` (`#43`).**

- **Endpoint:** `ws://127.0.0.1:8788` by default (configurable in Settings; `8787` stays reserved for `radar-server`). Fail loudly if the configured port is occupied; no random fallback port and no unauthenticated HTTP discovery endpoint.
- **Protocol:** `protocol_version: 1` with JSON `auth` / `auth_ok` handshake within `2s`.
- **Origin & Auth:**
  - Reject empty `Origin` or anything not starting with `chrome-extension://` or `moz-extension://`.
  - Pin the exact extension `Origin` in the desktop SQLite settings DB on first valid handshake (cleared only via **Reset paired origin** or **Rotate token**).
  - Pairing token stored exclusively via `SecretStore` under slot `radar-bridge-token` (full service name `dev.radar.desktop.radar-bridge-token`); never stored in SQLite or plaintext files.
  - Close codes: `4001` (displaced active socket, terminal), `4002` (rejected/rotated token, terminal).
- **MV3 Resilience & `v0.4.0` Extension Behavior:**
  - Set `"minimum_chrome_version": "116"` in the extension manifest.
  - Send a `20s` keepalive ping to satisfy Chromium MV3 service worker idle rules.
  - Persist finished `ai_generate` results in extension storage for a **`5-minute` TTL** while disconnected.
  - Optional `launched_tab?: boolean` on `AiGeneratePayload` (`skip_serializing_if = "Not::not"`) lets the extension reuse cold-launched fresh AI tabs reactively without touching existing conversation tabs.
  - Current `v0.4.0` tab auto-close behavior settles in `500ms` when a streaming Stop button was observed (`1.5s` fallback otherwise) with `120ms` polling; this is an implementation detail rather than a hard spec requirement.
  - **Package manager standard:** `pnpm` is the standard for `extension/`. `v0.4.0` currently uses `npm` (`package-lock.json`); migrating `extension/` to `pnpm` (`pnpm-lock.yaml`, pinned `packageManager`, updated CI) is tracked under `#14`.
- **`auth_fetch` Allowlist (remaining `#14` work):** Thin, allowlisted HTTPS GET fetch proxy (keep response parsing in Rust under `#13` unless DOM extraction is strictly required). Enforce explicit per-platform read-only path prefix allowlists (no open-ended wildcards):
  - `mostaql.com`: `/`, `/dashboard/bids`, `/project/`, `/projects/` (verified against live routes during `#14` implementation)
  - `khamsat.com`: `/user/`, `/requests/`
  - `nafezly.com`: `/project/`, `/projects/`
  - `kafiil.com`: `/u/`, `/project/`, `/projects/`
  - Reject embedded credentials, fragments, and non-allowlisted hosts/paths with `forbidden_url`.
- **Supersedes / Removes:**
  - `#12`: drops port `47321`, `bridge.prompt` envelope, `bridge-token` slot, and one-way restriction.
  - `#13`: replaces references to a `"local 127.0.0.1 bridge HTTP server"` with `#14`'s WebSocket bridge.
  - `#16`: drops HTTP port `47831`, `RADAR_BRIDGE_PORT`, and plaintext `bridge_token` file.
  - `#23`: drops Chrome Native Messaging (stdio JSON); reuses `#14`'s WebSocket bridge.

### C2. Auto-Apply & AI-to-Prefill Chaining (`#12`, `#14`, `#16`, `#19`, `#23`, `#32`, `#33`)

- **`#23` downgraded to prefill-only:** Remove unattended `submit_proposal` execution, `CURRENT_RISK_ACK_VERSION`, and `submission_locks`. Manual form submission stays strictly required on all platforms.
- **`#33` Standing Consent approved:** Allow opt-in, user-configured **Standing Consent** chaining `ai_generate` → `autofill_proposal` without a preview step, with manual submit still required.
- **`#14` amended:** Carve out `#33`'s opt-in Standing Consent chaining from the no-chaining out-of-scope rule; keep automatic submission out of scope.
- **`#12` amended:** Adopt `#14`'s two-way `ai_generate` (returning completed assistant text to `drafts`).

### C3. Split `default_templates` vs `prompt_templates` (`#12`, `#16`, `#19`, `#21`, `#23`, `#31`)

- **`default_templates` (existing table, `#19` only):** Static plain-text Quick Apply proposals.
  - Columns added: `is_default INTEGER NOT NULL DEFAULT 0`, `normalized_category TEXT`.
  - Partial unique indexes: `UNIQUE(is_default) WHERE is_default = 1`, `UNIQUE(normalized_category) WHERE normalized_category IS NOT NULL`.
  - Validation: plain text only (no `{placeholder}` interpolation), max `16_000` Unicode scalar values.
  - Category resolution uses `#22`'s `normalize_text` (with `، → ,`) and canonical `JobCategory` mapping, falling back to `is_default = 1`.
- **`prompt_templates` (new table, `#21`/`#12` only):** AI prompt templates with `{placeholder}` interpolation.
  - Columns: `id INTEGER PRIMARY KEY AUTOINCREMENT`, `name TEXT NOT NULL`, `category TEXT`, `body TEXT NOT NULL`, `system_prompt_id INTEGER REFERENCES system_prompts(id) ON DELETE SET NULL`, `updated_at TEXT NOT NULL`.
  - Unique index: `idx_prompt_templates_name_nocase ON prompt_templates(name COLLATE NOCASE)`.
  - First-launch seeding of 3 English starters gated strictly by `sync_state.prompts_seeded`.
  - `sync_state.last_used_template_id` references `prompt_templates(id) ON DELETE SET NULL`.
- **`#16`:** Looks up `#19`'s `default_templates` via `normalized_category` → `is_default = 1` (never raw `category`).
- **`#23`:** Uses `#19`'s `default_templates` as fallback few-shot style examples when fewer than `K` `proposals` exist (never `prompt_templates`).

### C4. Drop `past_proposals` & Auto-Detected `Sent` Applications (`#12`, `#13`, `#23`)

- The legacy empty `past_proposals` table was **dropped in `v0.4.0`** (`user_version = 2`). Use `proposals` at the SQLite storage layer as the single submitted-applications table.
- Storage columns already live on `proposals`:
  - `is_pinned INTEGER NOT NULL DEFAULT 0`
  - `language TEXT`
  - `skills_json TEXT NOT NULL DEFAULT '[]'`
  - `category TEXT`
  - `outcome TEXT CHECK (outcome IS NULL OR outcome IN ('won', 'lost', 'withdrawn'))`
- **`#13` scope (updated post-`v0.4.0`):** `Sent` applications are **strictly auto-detected via `#14`'s `auth_fetch`** (`#13` is explicitly blocked by `#14`'s `auth_fetch`). Manual bid creation, manual editing of synced bid bodies, the `P` / `Mark Applied` shortcut, and any manual `Mark Sent` fallback are **dropped**.
  - Keep local metadata controls (`is_pinned`, `outcome`, `notes`) and allow hiding or archiving bad/duplicate synced entries (`is_hidden`).
  - Keep **Delete** for `Drafts` (required because **`Propose`** auto-saves on close).
  - Include sync-failure UX: last sync timestamp, clear auth/fetch error state, and a manual **Sync now** trigger.
- Derive `jobs.is_applied` strictly as `EXISTS(SELECT 1 FROM proposals WHERE job_id = jobs.id)` (including `is_hidden = 1` rows).
- Update `#12` and `#23` to read/write `proposals` (replacing all `past_proposals` references).

### C5. Notification Prefill & Platform Capability Gate (`#14`, `#16`, `#19`, `#32`)

- Adopt `#16`'s **tray-preserving flow** (clicking **Prefill** keeps Radar closed in the tray, marks read, refreshes badge, triggers prefill via `#14` bridge).
- Use `#19`'s centralized platform capability check everywhere (reading pane, `A` shortcut, command palette, notification button):
  - Enabled: `mostaql`, `khamsat`, `nafezly`, and `kafiil` (`kafiil` bid form selectors verified live in `#46` and re-verified on project `26974` in `#60`; `nafezly` `form#offer-form` / `#offer_description` verified live on project `60652` in `#60`).
- Send `#19`/`#32`'s `bid_usd` and `delivery_days` through `#14`'s `autofill_proposal` command.
- **Draft lookup priority in `drafts`:** `queued` → `final` → `draft` (each matching `job_id` first, then `(platform, external_job_id)` with `job_id IS NULL`, newest `updated_at DESC, id DESC`), then fall back to `#19`'s `default_templates`.
- **Failure behavior:** On `#14` bridge failure (disconnected, timeout, `permission_required`, `unsupported`), show an OS notification or toast with actionable guidance instead of failing silently.

### C6. Nullable `jobs.posted_at` (`#15`, `#17`, `#24`)

- Adopt `#24`: keep `jobs.posted_at` nullable (`None` when unparseable); never substitute `scraped_at` into `posted_at`.
- Normalize all non-null `posted_at` and `scraped_at` values to fixed-width UTC `YYYY-MM-DDTHH:MM:SSZ` (`SecondsFormat::Secs, true`).
- `#17` removes the `NULL`→`scraped_at` backfill and queries/indexes using the exact same expression:
  ```sql
  CREATE INDEX IF NOT EXISTS idx_desktop_jobs_effective_posted_platform
      ON jobs(COALESCE(posted_at, scraped_at), platform);
  ```
- `#15` SignalR ingestion must obey `#24`'s `resolve_posted_at` (leave `posted_at = None` when unparseable).

### C7. Timezones (`#15`, `#17`, `#18`, `#23`)

- Use `chrono_tz::Africa::Cairo` (handling EET/EEST DST transitions without `.unwrap()`/`.single()`) for all active scrape windows, quiet hours, and daily caps (`#15`, `#18`, `#23`).
- Rename `#15` UI labels from `"EET"` to `"Cairo time"` (retaining existing DB column names or documenting them as Cairo local wall-clock time).
- Keep `#17` Analytics on an **isolated** fixed `UTC+02:00` helper labeled `UTC+2` so summer DST never skews chart labels or buckets.

### C8. Private Job Notes Save Model (`#30`, `#35`)

- Adopt `#35`'s debounced auto-save for `#30` `jobs.notes`: `600 ms` after last keystroke, immediate flush on blur, selection change (`selected_job_id`), and app quit.
- Replace `#30`'s disabled **Save note** button and toast confirmation with inline status beside the note header: `Unsaved`, `Saving…`, `Saved`, or `Save failed` (with **Retry**).
- Retain `Ctrl+Enter` as an immediate manual flush shortcut.

### C9. Unified Applications & Settings Information Architecture (`#12`, `#13`, `#14`, `#15`, `#19`, `#21`, `#23`, `#31`, `#32`, `#33`)

- **Applications sidebar view** (no new top-level sidebar tabs; 2 tabs, shipped in `v0.4.0` matching Inbox's `324px` split-pane layout):
  1. **Sent** (default) — `#13` auto-detected applications tracker (synced via `#14`'s `auth_fetch`, status filter, summary strip, Mostaql 30-day quota strip, local `is_pinned` / `outcome` / `notes` / hide-or-archive, sync-failure UX + manual **Sync now**). No manual bid creation or `Mark Sent` fallback.
  2. **Drafts** — `#12`/`#19`/`#23` drafts (with **Delete**), ranked `#23` review queue, linter flags, regenerate/prefill actions.
- **Settings dialog** (`#15`'s 5-tab cap lifted in `v0.4.0`; 7 tabs total):
  1. **Appearance** (existing)
  2. **Notifications** (existing + `#10`/`#26` diagnostics & test button)
  3. **Server** (existing + `#15` `MonitoringMode` selector)
  4. **Sources** (existing + `#11` Enabled, `#26` Alerts mute, `#27` Last new job / warning / Copy health report)
  5. **Storage** (existing + `#28` Data section; no raw table names)
  6. **Templates** *(implemented in `#19`)* — `#19` static Quick Apply templates, `#32` pricing/delivery defaults, `#31` freelancer personas.
  7. **Drafting** *(shipped in `v0.4.0`)* — `#12` Gemini settings, `#21` prompt templates & system prompts, `#33` Standing Consent, `#14` WS bridge settings, `#23` scoring & prefill rules.
- **Internal naming alignment:** Keep SQLite table names `proposals` / `proposal_sync_state` and `proposal_store.rs` at the storage layer only. Track a standalone refactor PR ([`#44`](https://github.com/MahmoudAhmed184/Radar/issues/44)) to rename the UI symbols (`SidebarView::Proposals` → `SidebarView::Applications`, `ProposalsTab::Submitted` → `ApplicationsTab::Sent`, `nav-proposals` → `nav-applications`, `cmd-go-proposals` → `cmd-go-applications`, `proposals.rs` → `applications.rs`, `proposals-*` widget keys, `proposals_tab` / `submitted_proposals` / `selected_submitted_id` / `proposals_count()`, `main.rs` snapshot scenes `proposals*` → `applications*`, associated tests, and `.github/workflows/ci.yml` snapshot scenes) to match the shipped UI labels.

### C10. Notification Icon Ordering (`#10`, `#20`)

- Land `#20` **before** `#10`.
- Amend `#10` to register `.icon_name(APP_ID)` (`"dev.radar.desktop"`) directly instead of `"preferences-desktop-notification-bell"`.

### C11. `proposals.notes` Single Source of Truth (`#13`, `#30`)

- Amend `#13` to adopt `#30`'s ownership rule: when `proposals.job_id IS NOT NULL`, read and write `jobs.notes` directly (keeping `proposals.notes = NULL`).
- When linking an unlinked proposal (`job_id IS NULL`) with non-empty `proposals.notes` to a job with non-empty `jobs.notes`:
  - If trimmed `jobs.notes == trimmed proposals.notes`, or `jobs.notes` already contains trimmed `proposals.notes`, keep `jobs.notes` unchanged.
  - Otherwise append `"\n\n---\n" || proposals.notes`.
  - Set `proposals.job_id = job_id` and `proposals.notes = NULL` inside one transaction.

---

## Shared Schema & Cross-Cutting Contracts

### 1. Numbered Migration Runner (`user_version = 11` live on `#19` branch)
`PRAGMA user_version` migrations are **live at version `11`** on `DesktopStore` (through `v10→v11` in `#19` / PR `#60`, adding `default_templates.is_default`, `default_templates.normalized_category`, and partial unique indexes; earlier steps include `v1→v2`: `proposals`, `proposal_sync_state`, `prompt_templates`, `ai_settings`, `drafts` extensions, `sync_state.prompts_seeded` / `last_used_template_id`, drop `past_proposals`; `v2→v3`: `gemini_thinking_level`, `gemini_temperature_enabled`, `gemini_max_tokens_enabled`, `gemini-helium` and `8192` token defaults). All subsequent feature migrations must be ordered, idempotent, transactional steps starting from **`v11 → v12+`**. `ServerStore` has its own `PRAGMA user_version` runner.

### 2. Unified `drafts` Table Schema (`#12`, `#14`, `#16`, `#19`, `#23`, `#31`, `#33`)
Single additive migration over existing `drafts` ([desktop_store.rs](file:///home/mahmoud-ahmed/Projects/Radar/crates/radar-storage/src/desktop_store.rs#L159-L171)):

```sql
CREATE TABLE IF NOT EXISTS drafts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id INTEGER REFERENCES jobs(id) ON DELETE SET NULL,
    platform TEXT NOT NULL,
    external_job_id TEXT,
    system_prompt_id INTEGER REFERENCES system_prompts(id) ON DELETE SET NULL,
    template_id INTEGER REFERENCES default_templates(id) ON DELETE SET NULL,
    prompt_template_id INTEGER REFERENCES prompt_templates(id) ON DELETE SET NULL,
    draft_text TEXT NOT NULL,
    model_name TEXT,                        -- preserved from existing schema (fixes #33 `model`)
    execution_mode TEXT,                    -- 'direct_api' | 'web_bridge' | 'quick_apply'
    provider TEXT,
    prompt_snapshot TEXT,
    suggested_bid REAL,                     -- replaces #19 `amount`
    suggested_days INTEGER,
    currency TEXT,
    request_id TEXT,
    error_reason TEXT,
    expires_at TEXT,                        -- YYYY-MM-DDTHH:MM:SSZ
    user_edited INTEGER NOT NULL DEFAULT 0,
    past_proposal_ids_json TEXT NOT NULL DEFAULT '[]',
    linter_flags_json TEXT NOT NULL DEFAULT '[]',
    persona_id TEXT REFERENCES freelancer_personas(id) ON DELETE SET NULL,
    persona_name TEXT,
    status TEXT NOT NULL DEFAULT 'draft' CHECK (status IN (
        'draft', 'final', 'archived', 'queued',
        'prefilled', 'failed', 'expired', 'superseded'
    )),
    created_at TEXT NOT NULL,               -- YYYY-MM-DDTHH:MM:SSZ
    updated_at TEXT NOT NULL                -- YYYY-MM-DDTHH:MM:SSZ
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_request_id
    ON drafts(request_id) WHERE request_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_queued_job
    ON drafts(job_id) WHERE status = 'queued' AND job_id IS NOT NULL;
```

- **Supersede rule:** `#19`'s `BEGIN IMMEDIATE` supersede skips overwriting any row where `user_edited = 1` unless the user explicitly confirms overwrite.

### 3. Mostaql Stage 2 Client Metadata (`#18`, `#21`, `#23`, `#24`, `#29`)
- Single source of truth on both `ServerStore.jobs` and `DesktopStore.jobs`:
  - `client_metrics_json TEXT` (versioned `#23` schema with three-state values: `Value(T) | NotCalculated | Missing`).
  - `duration_raw TEXT` and `project_status TEXT` (`ProjectStatus`: `open | in_progress | completed | closed | unknown`).
  - `#24` fields: `project_type TEXT`, `renew_every TEXT`, `renew_raw TEXT`, `budget_raw TEXT`, `duration_days INTEGER`.
  - `#29` fields: `detail_status TEXT`, `detail_fetched_at TEXT`, `detail_last_attempt_at TEXT`, `detail_error TEXT`.
- One canonical mapper in `radar-core` converts `Job` + `client_metrics_json` + `duration_raw` + `project_status` into `#21`'s 20 placeholders (preserving compatibility placeholder names such as `underway_projects`, `communications`, `client_joined`, `duration`).

### 4. Mostaql 30-Day Bid Credits (`#13`, `#23`)
- Drop `#23`'s `bid_credit_ledger` and standalone `credit_state` balance duplication.
- Extend `#13`'s `proposal_sync_state` with `active_projects_count INTEGER` (and reuse existing `available_bids`, `quota_fetched_at`, and `last_synced_at` for `#23` staleness checks).
- Compute rolling 30-day usage directly from `#13`'s `proposals` table.

### 5. Platform Preferences vs Mode-Scoped Scraper State (`#11`, `#15`, `#26`, `#27`)
Replace the overloaded `local_fallback_config` with two tables:

```sql
-- Global per-platform preferences (survive #15 MonitoringMode switches)
CREATE TABLE IF NOT EXISTS platform_preferences (
    platform TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL DEFAULT 1,
    alerts_muted INTEGER NOT NULL DEFAULT 0
);

-- Mode-scoped local scraping state & health telemetry (#15, #27)
CREATE TABLE IF NOT EXISTS local_scraper_state (
    mode TEXT NOT NULL,                     -- 'radar' | 'signalr' | 'local'
    platform TEXT NOT NULL,
    local_ip INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'idle',
    last_check_at TEXT,
    last_success_at TEXT,
    last_new_job_at TEXT,
    last_http_status INTEGER,
    consecutive_http_failures INTEGER NOT NULL DEFAULT 0,
    consecutive_zero_parses INTEGER NOT NULL DEFAULT 0,
    backoff_until TEXT,
    last_etag TEXT,
    last_modified TEXT,
    last_error TEXT,
    total_inserted INTEGER NOT NULL DEFAULT 0,
    coverage_warning_json TEXT,
    last_listing_ids_json TEXT,
    PRIMARY KEY (mode, platform)
);
```

- Migration seeds `platform_preferences` strictly with `enabled = 1, alerts_muted = 0` (never reading `server_config.enabled_platforms`).
- Existing `local_fallback_config` rows migrate into `local_scraper_state` under `mode = 'radar'`; `signalr` rows seed with `local_ip = 0`; `local` rows seed with `local_ip = 1` (all four enabled locally).

### 6. Shared Desktop Ports & Top Bar Layout
- **`NotificationTraySink` (`#10` base):** Returns `Result<(), String>`; extended sequentially by `#15` (`notify_admin_message`), `#16` (`prefill` action labeled **Prefill** on all four supported platforms, `30s` auto-dismiss on job notifications), and `#18` (coalesced tracking summary).
- **`ClipboardPort`:** One persistent `arboard::Clipboard` handle (Linux `wayland-data-control`) shared by `#12`, `#14`, `#19`, `#21`.
- **`UrlLauncher`:** Single `xdg-open` wrapper forwarding `XDG_ACTIVATION_TOKEN` (no shell, validated `http`/`https` URL).
- **Job detail pane top bar (verified at `960x620`):**
  1. Primary **Quick Apply** split button (`#19` template apply + `#33` **Quick Apply with Assistant**)
  2. Secondary **AI** split button (`#21` copy prompt + `#12` **`Propose`** composer)
  3. Icon buttons: **Track** (`#18`), **Refresh details** (`#29`), **Open**
- **Shortcut blocker (`#21`):** Block `J`, `K`, `B`, `O`, **`A`**, and **`T`** whenever any dropdown menu, modal, dialog, or text input is open/focused (`P` / `Mark Applied` shortcut removed in `v0.4.0`).

### 7. Additional Locked-Down Per-Issue Decisions
| Issue | Decision |
| --- | --- |
| `#10`, `#11` | Name method `set_notification_state(job_id, state)` and enum `NotificationDispatchMode`. `#11` quiet-seed uses `NotificationState::SuppressedCatchUp`, suppresses `notify_job_summary` (`>= 4` jobs), and uses `#10`'s alert-eligible rule (0 active profiles = eligible). |
| `#12` | *(Shipped in `v0.4.0` / PR `#43`)* Defaults: `DEFAULT_GEMINI_MODEL_ID = "gemini-helium"`, `gemini_thinking_level = "low"` (`thinkingConfig.thinkingLevel`), `gemini_temperature_enabled = 0` (omitted by default), `gemini_max_output_tokens = 8192` (`gemini_max_tokens_enabled = 1`). Inbox button and modal renamed to **`Propose`**; **`Save draft`** removed (auto-saves on close when non-empty; no toast on empty generate). |
| `#13` | On `Partial` sync, preserve current `auth_status` unless it is `'expired'` or `'error'` (never promote `'not_connected'` or `'error'` to `'ok'`). |
| `#15` | Use `wreq` built-in WebSocket (`ws`) support for SignalR *(verify exact Cargo feature flag name on `wreq 0.16.5` when online; `Cargo.lock` currently has no `tokio-tungstenite`)*. Freeze both `last_synced_seq_id` and `last_event_seq_id` outside `radar` mode. |
| `#17` | Check non-USD / `budget_raw` before `budget_min IS NULL AND budget_max IS NULL` so `#24` non-USD rows classify under **Non-USD or invalid budget**. |
| `#18` | Public HTTP + `moli` polling (`radar` = server-driven; `local`/`signalr` = desktop-driven without mutating server cursors). `PUT /tracked/...` above 25-cap returns `409 Conflict`. Reconnect coalescing emits a summary notification. Columns: `duration_raw TEXT`, `project_status TEXT`; enum `ProjectStatus { Open, InProgress, Completed, Closed, Unknown }`. |
| `#23` | Prefill-only: drop `CURRENT_RISK_ACK_VERSION`, `submission_locks`, and `bid_credit_ledger`. Split three-state defaults into `allow_new_client_metrics INTEGER NOT NULL DEFAULT 1` and `allow_missing_client_metrics INTEGER NOT NULL DEFAULT 1`. Provide explicit `CREATE TABLE` DDL with `YYYY-MM-DDTHH:MM:SSZ` timestamps and `apply_policies.system_prompt_id ... ON DELETE SET NULL`. Land `#31` before `#23` Stage 2b so `freelancer_profile.bio` is never read. |
| `#25` | Mandate one `DesktopStore` write helper that always recomputes `search_text_norm`, backed by SQLite `AFTER INSERT`, `AFTER UPDATE OF search_text_norm`, and `AFTER DELETE` triggers on `jobs_fts`. |
| `#27` | Disable outage gap check in `signalr` mode, reset `last_listing_ids_json` on `#15` mode switch, and include HTTP `202` in 3-strike challenge handling. |
| `#28` | Omit `server_base_url` from `SettingsExport`. Exclude or reset `proposal_sync_state` on restore/import so stale sync cursors do not break `#13` syncing. Protect active `drafts` (`status IN ('draft', 'final', 'queued')`) during history cleanup. Call `sync_all()` on any retained `VACUUM INTO` snapshot file and check free disk space before vacuuming. |
| `#29` | `merge_detail_non_destructive` covers `#18` (`duration_raw`, `project_status`), `#24` (`project_type`, `renew_*`, `budget_raw`, `duration_days`), and `#23` (`client_metrics_json`). Route manual **Refresh details** through `#18`'s priority `moli` gate at `Check now` priority; write `DetailFetchStatus::Deferred` when deferred under load or quiet hours. Return `409 Conflict` (disabled platform) and `502 Bad Gateway` (transient upstream failure). Reuse `ServerEvent::Job` with desktop upsert semantics without overwriting active `#30`/`#35` note edits. |
| `#31` | `freelancer_personas.id TEXT PRIMARY KEY` (UUID v4). Prompt contract strictly sends 4 fields (`experience`, `portfolio`, `tone`, `language`); remove `"five drafting fields / persona context"`. |
| `#32` | Dedicated singleton table `quick_apply_settings(id INTEGER PRIMARY KEY CHECK (id = 1), price_position_pct INTEGER NOT NULL DEFAULT 0, extra_days INTEGER NOT NULL DEFAULT 0)`, guarded by `#35`. Use integer math `(min * 100 + (max - min) * pct + 50) / 100`. Define `bid_skip_reason = "invalid_form_budget_range"` when `form_min > form_max`. |
| `#33` | Local-only singleton table `ai_standing_consent` (excluded from `#28` export; forced off on import). Reference `SecretStore` (not hardcoded KWallet) for `key_revision`. Use active in-session `#31` persona override (fallback to default). Pass `#32` `bid_usd`/`delivery_days`. Run `#23` Stage 1 hard gates on draft reuse (explicit override warning for user-written drafts). Enforce Standing Consent or preview modal on **Regenerate**. |
| `#34`, `#35` | `#34` defers list reflow during `#35` post-blur `Unsaved`, `Saving…`, or `Save failed` states. Add `PendingAction::SwitchItem { id: String }` to `#35` for switching templates, prompts, or personas (using `String` to accommodate both integer IDs and `#31` UUIDs). Exclude idle **`Propose`** drafts from `#35`'s unsaved-changes guard (since `Propose` auto-saves on close). Closing **`Propose`** during an active in-flight generation (Direct Gemini or Web Bridge) never shows a blocking dialog; instead, the request continues silently in the background and saves its completed output to `Drafts` (without stealing clipboard or launching browser tabs on background failure). |

---

## Phased Implementation Order

- **Done in `v0.4.0`:** `#9`, `#20`, `#10`, `#11`, `#22`, `#12`, `DesktopStore`'s `PRAGMA user_version = 3` migration runner, and `#14`'s base WS bridge + MV3 extension + `ai_generate` (with `launched_tab`).

Remaining work:

1. **Phase 0 — Remaining Foundation:** `ServerStore`'s `PRAGMA user_version` migration runner, `ClipboardPort`/`UrlLauncher` consolidation as needed, and `#29`'s `.no_proxy()` on `WreqTransport::plain_local()`.
2. **Phase 1 — Modes & Alerting:** `#15` (`platform_preferences` + `local_scraper_state` split) and `#26`.
3. **Phase 2 — Metadata, Refresh, Search, Health, & Analytics:** `#18` (core parsing + `Africa/Cairo`) + `#24`, `#25`, `#29`, `#27`, `#17`, `#34`.
4. **Phase 3 — Tracking, Notes, & Backups:** `#18` (tracking loop & SSE sync), `#30` + `#35`, `#28` (exclude/reset `proposal_sync_state` on restore/import).
5. **Phase 4 — Remaining Bridge, Templates, Prompts, & Personas:** `#14` remaining work (`auth_fetch`, `autofill_proposal`, `npm` → `pnpm` migration + CI), `#19`, `#21` remaining UI polish, `#31` (ahead of `#23` Stage 2b), `#32`, `#16`.
6. **Phase 5 — Auto-Detected Applications, Assistant, & Scoring/Prefill:** `#13` (strictly blocked by `#14`'s `auth_fetch`), `#33`, `#23` (prefill-only).

*(Standalone UI cleanup tracked separately in [`#44`](https://github.com/MahmoudAhmed184/Radar/issues/44).)*

## Verification Items Before Coding Starts
- ~~Confirm `DEFAULT_GEMINI_MODEL_ID`~~ — **Resolved in `v0.4.0`:** `DEFAULT_GEMINI_MODEL_ID = "gemini-helium"` (both the default model ID and the `SecretStore` slot name).
- Verify the exact Cargo feature name for WebSocket client support on `wreq 0.16.5` (not cached offline in this container).
- Verify exact authenticated read-only path prefixes per platform for `#14`'s `auth_fetch` allowlist against live sessions during `#14` implementation.
