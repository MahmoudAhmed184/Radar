> **Note:** This is the original v1 baseline specification. For current architecture, schema (`proposals` replacing `past_proposals`, `PRAGMA user_version = 11` on `DesktopStore`), UI naming (`Applications` / `Sent` / `Drafts`, `Settings → Server`, `Settings → Templates`, `Settings → Drafting`, `Propose`), `Cairo time`, and reconciled backlog decisions, [docs/adr/0001-backlog-reconciliation.md](adr/0001-backlog-reconciliation.md) is the superseding source of truth.

## Problem Statement

As an independent freelancer targeting Arabic-region freelance marketplaces (Mostaql, Khamsat, Nafezly, and Kafiil), manually refreshing multiple platforms throughout the day is slow, distracting, and causes missed opportunities when high-value projects receive dozens of bids within minutes of posting. Existing desktop tools are often Electron-based and waste hundreds of megabytes of RAM and GPU memory in the background, while naive scrapers either burn money on cloud hosting, trigger Cloudflare/WAF bans from datacenter IPs, flood the user with irrelevant listings, or spam desktop notifications during sleep and deep-focus hours. I need a lightweight, near real-time personal monitoring system that runs continuously on free student infrastructure, filters out noise with deterministic precision, stays nearly invisible in system resources on CachyOS KDE Plasma, and preserves raw market history and schema foundations for future analytics and human-in-the-loop AI proposal assistance.

## Solution

Build a personal, two-part Rust system in a single shared Cargo workspace:

1. **Always-On Scraper & Sync Server:** A single compiled Rust binary hosted on a free Azure for Students Linux VM that scrapes `mostaql.com/projects`, `khamsat.com/requests`, `nafezly.com/projects`, and `kafiil.com/projects` over plain TLS-fingerprinted HTTP every ~35 seconds (with randomized jitter) during a configurable 12-hour daily window. It stores every unseen job raw in SQLite (WAL mode) with a monotonic sequence ID and streams new jobs instantly to the desktop over a private Tailscale network via Server-Sent Events (SSE) with reconnect catch-up.
2. **Ultra-Lean Native Desktop Client (CachyOS / KDE Plasma):** A native desktop app built on a pinned commit of `anomalyco/rune` that starts silently in the KDE Plasma system tray and releases its GPU device and window surfaces whenever closed to tray. It maintains a local SQLite copy for offline browsing, evaluates incoming jobs against named multi-profile deterministic filters (with Arabic/English normalization), respects independent quiet hours without post-quiet popup storms, alerts on scraper blocks with a one-click per-platform fallback to local residential-IP scraping, lets the user manage the server's schedule remotely over Tailscale, and reserves the local database tables needed for v2 analytics and `gemini-helium` assisted applying.

## User Stories

### Job Monitoring & Real-Time Ingestion

1. As a freelancer, I want the server to monitor `mostaql.com/projects`, `khamsat.com/requests`, `nafezly.com/projects`, and `kafiil.com/projects` automatically, so that I do not have to manually refresh four websites to discover new work.
2. As a freelancer, I want the server to check job listing pages every 30 to 45 seconds with randomized jitter, so that I receive near real-time alerts while avoiding fixed-interval bot detection patterns.
3. As a freelancer, I want the scraper to send conditional HTTP headers (`ETag` and `If-Modified-Since`) on list requests, so that unchanged pages consume minimal bandwidth and reduce server load on target sites.
4. As a freelancer, I want the scraper to perform two-stage fetching (fetching full project detail pages only for unseen platform and external ID pairs), so that it minimizes outbound requests and avoids triggering rate limits.
5. As a freelancer, I want each job to be deduplicated by `(platform, external_id)` and inserted once by listing discovery (with explicit opt-in re-polling available only for tracked projects under issue #18 / ADR 0001), so that I never receive duplicate alerts or waste requests refreshing stale postings.
6. As a freelancer, I want the server to discard raw HTML immediately after extracting structured job fields, so that disk usage stays small while preserving structured history indefinitely for future analytics.
7. As a freelancer, I want the server to store every scraped job raw before any filtering is applied, so that I can refine filter rules later and analyze full market trends in v2 without data loss.
8. As a freelancer, I want the server to only scrape during my configured 12-hour daily window in Cairo time, so that I stay within safe daily request volumes and monitor only when I am active.

### Synchronization, Connectivity & Security

9. As a freelancer, I want my desktop app to receive newly scraped jobs instantly over a persistent SSE connection from the server, so that the 35-second scraping latency is preserved end-to-end.
10. As a freelancer, I want my desktop app to automatically fetch all missed jobs using my last synced monotonic sequence ID (`since_seq`) whenever it starts up or reconnects, so that jobs posted while my PC was off or offline are never lost.
11. As a freelancer, I want all traffic between my CachyOS desktop and the Azure VM to travel exclusively over my private Tailscale tailnet with zero public inbound ports open on the VM, so that no unauthorized user can access my server or control endpoints without me managing domains or TLS certificates.
12. As a freelancer, I want a local SQLite copy of all synced jobs on my desktop, so that browsing my inbox, testing filters, and reviewing job details work instantaneously even when offline.

### Filtering & Noise Reduction

13. As a freelancer, I want to create, edit, enable, and disable multiple named Filter Profiles, so that I can track distinct skill tracks or project types independently.
14. As a freelancer, I want a job to trigger a match if it satisfies any active Filter Profile, so that separate profiles compose cleanly without requiring complex nested boolean expressions.
15. As a freelancer, I want each Filter Profile to support platform toggles, include keywords (matching any or all), and exclude keywords, so that I can isolate relevant gigs and block spam or unwanted domains.
16. As a freelancer, I want keyword matching to be case-insensitive and apply basic Arabic and English text normalization (such as hamza and character-variant normalization), so that spelling variations across Arabic dialects and mixed technical listings do not cause missed matches.
17. As a freelancer, I want each Filter Profile to filter by category/skill tags, minimum and maximum budget, and maximum existing offers count, so that I only get notified about competitive, well-funded projects.
18. As a freelancer, I want an "allow missing budget" option on budget filters, so that platforms without structured budget fields like Khamsat requests are not accidentally dropped when I set a budget floor.
19. As a freelancer, I want to run a live dry-run preview of a Filter Profile against my locally stored jobs while editing it, so that I can immediately verify how noisy or strict a rule is before activating it.

### Desktop Notifications, Quiet Hours & KDE Plasma Experience

20. As a freelancer on CachyOS KDE Plasma, I want matched jobs outside quiet hours to trigger native `org.freedesktop.Notifications` alerts, so that notifications integrate seamlessly with my desktop environment.
21. As a freelancer, I want clicking a desktop notification to open the Rune desktop window directly to that job's detail pane, so that I can evaluate the project immediately without searching the inbox.
22. As a freelancer, I want a one-click "Open in Browser" button in the job detail pane, so that I can jump straight to the live posting on the platform when I decide to bid.
23. As a freelancer, I want to configure desktop Quiet Hours in Cairo time independently of the server's 12-hour scraping window, so that I can keep collecting jobs during sleep or deep work without being interrupted.
24. As a freelancer, I want matched jobs arriving during Quiet Hours to save silently to my unread inbox and increment the system tray badge count without popping up notifications, so that I can review them calmly later.
25. As a freelancer, I want ending Quiet Hours to never trigger a burst of backlogged desktop notifications, so that I am not hit by a popup storm when I return to work.
26. As a freelancer, I want the desktop app to autostart silently into the KDE Plasma system tray at login via `systemd --user`, so that monitoring begins automatically without cluttering my workspace.
27. As a freelancer obsessed with low resource usage, I want the desktop app to release its GPU device and window surfaces whenever I close or minimize it to the tray while keeping background sync and filtering active, so that idle CPU RAM stays minimal and idle GPU VRAM drops to zero.

### Inbox Management

28. As a freelancer, I want an Inbox view showing a list of jobs alongside a detail pane, so that I can triage opportunities rapidly in one place.
29. As a freelancer, I want to mark jobs as `Unread`, `Saved`, `Applied`, or `Dismissed`, so that I can track my application pipeline and clear processed leads out of my active queue.
30. As a freelancer, I want the system tray icon badge to reflect my current unread matched jobs count, so that I can tell at a glance whether new leads are waiting.

### Scraper Health, Anti-Bot Resilience & Remote Control

31. As a freelancer, I want each freelance platform's scraping logic isolated in its own parser module behind a browser-impersonating TLS/HTTP2 client, so that markup changes or anti-bot friction on one site do not break the others.
32. As a freelancer, I want the scraper to automatically back off exponentially whenever a platform returns HTTP 403 or 429, so that temporary rate limits cool down instead of escalating into a hard IP ban.
33. As a freelancer, I want a dedicated "Scraper Health Warning" desktop notification whenever any platform hits three consecutive HTTP 403/429 blocks or three consecutive zero-result parses, so that I immediately know when a site blocked my VM IP or changed its HTML layout.
34. As a freelancer, I want a per-platform fallback toggle in Settings & Health that switches scraping for a blocked platform from the Azure server to my local CachyOS machine, so that I can immediately bypass datacenter IP blocks using my residential IP.
35. As a freelancer, I want to view scraper health status, pause or resume server scraping, and edit the server's 12-hour scraping schedule directly from the Rune Settings & Health view over Tailscale, so that I never need to SSH into the VM for routine adjustments.

### Infrastructure, Cost Control & V2 Readiness

36. As a student developer, I want the server deployed as a single off-VM-compiled `x86_64` binary on an Azure for Students Linux VM with explicit outbound IPv4 egress and a $50 budget alert, so that it runs reliably within my free student benefits without unexpected bills or VM out-of-memory build crashes.
37. As a freelancer planning for v2 AI-assisted bidding, I want v1's local SQLite database to already include tables for past proposals, default generic templates, custom system prompts, and drafts—and to use KWallet (Linux Secret Service) for sensitive credentials—so that v2 can plug in `gemini-helium` Free Tier drafting and companion-extension form injection cleanly without breaking migrations or storing secrets in plaintext.

## Implementation Decisions

### Workspace & Technology Stack

- **Single Shared Cargo Workspace:** Organize the project as one Rust workspace containing shared domain/parsing/filtering crates, the server binary crate, and the desktop binary crate so data types, platform parsers, text normalization, and filter logic are shared with zero drift.
- **Server Runtime & Dependencies:** Build the server with `axum` (0.8.9), `tokio`, `wreq` (0.16.3) + `wreq-util` (BoringSSL TLS, JA3/JA4, HTTP/2 browser emulation, and HTTP/1 header casing), `scraper` (0.29.0, `html5ever`-based CSS selectors), and `rusqlite` (0.44.0, bundled SQLite in WAL mode). Because `scraper::Html` is not `Send`, parse HTML into owned Rust domain structs immediately within synchronous scope before crossing async task boundaries.
- **Desktop Runtime & Dependencies:** Build the desktop client on a pinned `dev` commit of `anomalyco/rune` targeting CachyOS on KDE Plasma (English UI in v1; future Arabic RTL support leverages Rune's Parley text layout). Use `rusqlite` (bundled SQLite in WAL mode) locally and Linux Secret Service (KWallet) for secret storage.

### Scraping Pipeline & Anti-Bot Contract

- **Target Endpoints:**
  - Mostaql: `mostaql.com/projects`
  - Khamsat: `khamsat.com/requests` (service requests page only, not the service catalog)
  - Nafezly: `nafezly.com/projects`
  - Kafiil: `kafiil.com/projects`
- **Per-Platform Isolation:** Each target platform implements a common parser interface isolated into its own module, mapping platform-specific markup into a unified job schema with optional structured fields (budget, currency, skills/tags, category, offers count) so platforms without structured budgets (such as Khamsat) normalize cleanly.
- **Two-Stage HTTP-Only Fetch:** Poll each active platform's list endpoint on a randomized 30 to 45 second jitter interval (~35s average) during the active 12-hour Cairo time window using `ETag` / `If-Modified-Since`. Only fetch individual detail pages for `(platform, external_id)` pairs not already present in SQLite. Discard raw HTML immediately after parsing.
- **Immutability & Retention:** Deduplicate strictly by `(platform, external_id)`. Listing discovery never re-polls existing listings; explicit opt-in tracked-project monitoring and manual detail refresh are governed by [ADR 0001](adr/0001-backlog-reconciliation.md) and issues `#18` / `#29`. Retain all parsed job records indefinitely (~20–50 MB/year expected) to power v2 analytics.
- **Health Tracking & Exponential Backoff:** Track consecutive failures per platform. On HTTP 403 or 429, apply exponential backoff per platform without stalling healthy platforms. Emit a structured health-warning event after 3 consecutive HTTP 403/429 responses or 3 consecutive zero-parsed-job responses.
- **Local Residential-IP Fallback:** Because the scraping and parsing modules live in shared workspace crates, the desktop binary can execute the same scraper loop locally for any platform toggled to local fallback mode in Settings & Health, automatically pausing server scraping for that platform over the control API while local mode is active.

### Storage Schema & Sync Contract

- **Server SQLite (WAL Mode):**
  - Stores raw parsed jobs with a monotonic integer `seq_id`, unique constraint on `(platform, external_id)`, platform, title, description, URL, optional budget min/max/currency, category, skills/tags, offers count, posted timestamp, and scraped timestamp.
  - Stores server scraper configuration (12-hour Cairo time start/end window, global pause state, per-platform enabled/disabled state) and per-platform health telemetry (last success, last HTTP status, consecutive failure/zero-parse counts, active backoff until timestamp).
- **Local Desktop SQLite (WAL Mode):**
  - Mirrors synced jobs along with the local `last_synced_seq_id` cursor and per-job user triage state (`Unread`, `Saved`, `Applied`, `Dismissed`) plus matched filter profile IDs.
  - Stores named Filter Profiles, desktop Quiet Hours configuration, and per-platform local fallback preferences.
  - Reserves v2 schema tables in v1 migrations: `past_proposals`, `default_templates`, `system_prompts`, and `drafts`.
- **Private Sync & Control API (Tailscale-Only):**
  - Bind the Axum HTTP server exclusively to the VM's Tailscale interface IP (no public bind, no reverse proxy, no public TLS management).
  - **Catch-up Endpoint:** `GET /jobs?since_seq={N}` returns ordered jobs with `seq_id > N` so the client catches up reliably after startup or disconnect.
  - **Real-Time Stream:** `GET /events` (SSE) pushes newly inserted job events and scraper health-warning/status events in real time; client initiates catch-up first and deduplicates any overlap by `seq_id` when subscribing.
  - **Control & Health Endpoints:** Authenticated implicitly by Tailscale ACLs/network boundary; expose endpoints to inspect per-platform health status, update the 12-hour Cairo time scraping window, toggle global pause/resume, and enable/disable individual platforms on the server (used when switching a platform to local desktop fallback).

### Filtering, Quiet Hours & Desktop Lifecycle

- **Deterministic Local Filtering:** Evaluate incoming jobs locally against all active named Filter Profiles (logical OR across profiles). Each profile supports: platform whitelist, include keywords (configurable ANY/ALL mode), exclude keywords, case-insensitive matching with basic Arabic/English normalization (stripping diacritics, unifying alef/hamza/teh marbuta/alef maksura forms, and normalizing whitespace), category/skill tags, min/max budget bounds with an `allow_missing_budget` flag, and max existing offers count.
- **Dry-Run Testing:** Evaluating a draft Filter Profile runs the exact same deterministic filter engine against the local SQLite job archive and returns match counts and sample matched rows without modifying job states or triggering notifications.
- **Quiet Hours Isolation:** Desktop Quiet Hours (configured in Cairo time, supporting overnight ranges such as 23:00–07:00) gate only notification dispatch. Matched jobs arriving during quiet hours are still inserted into local SQLite as `Unread` and increment the tray unread badge, and are marked so that exiting quiet hours never replays suppressed popups.
- **Rune Zero-GPU Tray Architecture:** Enable Rune's `App::keep_running()` and `App::release_gpu_when_closed()` lifecycle hooks so closing the window destroys the GPU context and window surfaces while keeping the async background Tokio runtime (SSE client, optional local fallback scraper, filter engine, tray badge updater, and notification dispatcher) alive.
- **KDE Plasma Integration:**
  - Autostart via a `systemd --user` service launching the desktop app minimized directly into the tray (zero GPU initialized at boot).
  - System tray managed via Rune's `Tray::new` (`StatusNotifierItem`) displaying unread badge count and quick actions (Open Inbox, Pause/Resume Alerts, Quit).
  - Desktop notifications dispatched via `org.freedesktop.Notifications`; notification click action signals the running daemon to recreate the Rune window directly on the clicked job's detail pane.
- **V1 Rune UI Scope (Exactly 3 Views):**
  1. **Inbox:** Filterable job list (All / Matched / Unread / Saved / Applied / Dismissed), detail pane with full description/metadata, status action buttons, and one-click "Open in Browser".
  2. **Filters:** CRUD interface for named Filter Profiles with instant dry-run preview against locally stored jobs.
  3. **Settings & Health:** Quiet hours schedule, per-platform health indicators (status, last check, consecutive errors), per-platform local fallback toggles, and remote server controls (12-hour Cairo time schedule editor and global pause/resume).

### Hosting, Networking & Deployment

- **Azure for Students Provisioning:** Deploy on an `x86_64` Linux **B2ats v2** VM (preferred if student region quota allows) or **B1s** VM (750 free hours/month for 12 months, $100/year renewable student credit, no credit card).
- **Explicit Outbound Networking:** Because Azure retired default outbound internet access for new VNets after March 31, 2026, attach one Standard Public IPv4 (~$0.005/hour, ~$3.65/month covered by student credit) strictly for outbound scraping egress. Configure the Azure NSG to **deny all inbound traffic**; access the VM solely through Tailscale.
- **Cost Guardrail:** Configure an Azure Cost Management budget alert at $50.
- **Off-VM Build & Deploy:** Compile the `x86_64` Linux release server binary off the VM (via GitHub Actions free minutes or local CachyOS cross/container build matching the VM target) to avoid OOM crashes compiling Rust and BoringSSL on 1 GB RAM. Deploy the single binary over Tailscale via `scp` and restart its `systemd` unit.

## Testing Decisions

### What Makes a Good Test

- Tests must verify **external behavior and contracts only**, never private helper methods, internal data structures, or implementation details.
- Prefer real components (real SQLite WAL databases, real Axum router/SSE streams, real `scraper` HTML parsing against saved real-world HTML snapshots, real deterministic filter engine) over mocks.
- Minimize test seams across the codebase to the smallest set of true external I/O boundaries.

### Proposed High-Level Testing Seams (3 Seams Total)

Because this is a greenfield project with no existing seams or prior art, introduce exactly **three** top-level boundary seams:

1. **Outbound HTTP Transport Seam:** A single trait boundary wrapping `wreq` HTTP fetches (taking request URL + conditional headers, returning HTTP status, response headers, and body). Injecting recorded HTML fixtures from Mostaql, Khamsat, Nafezly, and Kafiil plus simulated HTTP `304`, `403`, and `429` responses lets integration tests drive the entire scraping pipeline—two-stage list/detail fetching, parsing, deduplication, raw HTML disposal, SQLite persistence, exponential backoff, and 3-failure health warning emission—without touching live websites.
2. **Clock Seam:** A single injected time source used by the 12-hour Cairo time scrape window scheduler, jitter/backoff calculations, and desktop Quiet Hours gate. Controlling the clock makes overnight quiet-hours transitions, post-quiet-hours non-replay guarantees, active scrape window boundaries, and exponential backoff windows 100% deterministic and instantaneous to test.
3. **OS Notification & Tray Sink Seam:** A single trait boundary on the desktop background engine wrapping `org.freedesktop.Notifications` dispatch and `StatusNotifierItem` badge updates. Pairing a real in-process Axum test server (backed by a temporary SQLite WAL database) with the real desktop sync/filter engine and this recording sink lets one high-level integration test verify the full end-to-end flow: HTML scrape -> server SQLite -> SSE push & `since_seq` reconnect catch-up -> local SQLite -> multi-profile filtering -> quiet-hours gating -> exact notification dispatch or silent unread badge increment.

### Modules to Test

- **Platform Parsers & Scraper Engine:** Tested through the Outbound HTTP Transport and Clock seams against realistic HTML fixtures (including missing budgets on Khamsat, malformed Arabic HTML, `304 Not Modified`, duplicate `(platform, external_id)` handling, 3x `403`/`429` backoff + health alert, and 3x zero-result parse alert).
- **Server HTTP/SSE & Control API:** Tested directly against the real Axum application with a temporary SQLite WAL database (`GET /jobs?since_seq=N`, live SSE streaming, schedule updates, global pause, and per-platform toggle).
- **Filter Engine & Text Normalization:** Tested via public profile evaluation and dry-run APIs covering Arabic/English normalization, ANY/ALL includes, excludes, budget bounds with and without `allow_missing_budget`, max offers count, and multi-profile OR composition.
- **Desktop Sync, Local Fallback & Quiet Hours Engine:** Tested end-to-end against the real test server using the Clock and OS Notification/Tray Sink seams (covering disconnect/reconnect catch-up without duplicates, quiet-hours suppression with no popup storm on exit, and switching a platform to local scraping fallback).
- **Manual Verification Boundary (Not Unit-Mocked):** Thin Rune UI rendering, `App::release_gpu_when_closed()` VRAM drop verification, KWallet Secret Service storage, `systemd --user` autostart, and KDE Plasma tray/notification click activation are verified manually on CachyOS KDE Plasma.

### Prior Art

- None — this is a greenfield Cargo workspace; the tests defined here establish the project's testing conventions.

## Out of Scope

- **Unattended Auto-Apply:** Automatically submitting proposals without explicit human approval is permanently excluded due to platform ToS violations, account ban risk, wasted bidding credits, and heavy browser automation overhead.
- **V2 Assisted Apply Implementation:** *(Historically out of scope for v1; now implemented across `v0.4.0` + `#14` + `#19` — see [ADR 0001](adr/0001-backlog-reconciliation.md).)* Calling the `gemini-helium` API to draft proposals from proposals/templates/system prompts and building the Manifest V3 companion browser extension to pre-fill platform forms for manual submission.
- **V2 Analytics Dashboard:** Charts, market trends, budget distributions, and bid-volume analytics UI are deferred to v2 (v1 only collects and retains the raw structured job history).
- **Additional Freelance Platforms:** Upwork and any platforms beyond Mostaql, Khamsat, Nafezly, and Kafiil are out of scope for v1.
- **Re-Polling Existing Jobs:** Automatic discovery re-polling of all listings remains out of scope. Explicit opt-in Track Project monitoring (`#18`) and manual Stage 2 Refresh details (`#29`) are implemented per [ADR 0001](adr/0001-backlog-reconciliation.md).
- **Arabic RTL UI Localization:** V1 desktop UI is English-only (though job content and filter normalization handle Arabic text); full Arabic RTL UI localization is deferred to a future release.
- **Non-CachyOS / Non-KDE Desktop Targets:** Windows, macOS, GNOME Wayland, and other window managers are out of scope for v1.
- **Headless Browser Scraping:** Playwright, Puppeteer, or embedded Chromium scraping is excluded to preserve minimal memory footprint and avoid heavy server dependencies.
- **Public Internet Exposure:** Public HTTP listeners, custom domains, reverse proxies, and Let's Encrypt TLS automation are excluded in favor of Tailscale-only access.

## Further Notes

- **Triage Label:** Apply `ready-for-agent` when publishing this specification to the project issue tracker.
- **Rune Pre-Release Pinning:** Because `anomalyco/rune` (open-sourced December 17, 2026) is pre-release with no tagged releases, pin an exact verified `dev` git commit in the Cargo workspace and upgrade deliberately to insulate against API churn.
- **Gemini Helium Free Tier Privacy (V2 Planning):** When implementing v2 assisted apply on the `gemini-helium` API Free Tier, keep confidential client NDAs, private credentials, or sensitive personal data out of prompts and templates, as Google's Free Tier terms permit prompts and responses to be used to improve Google products.
- **Azure Student Lifecycle:** Monitor the $50 Azure Cost Management alert and track the 12-month free B-series VM window and annual student credit renewal; standard outbound IPv4 charges (~$3.65/month) draw from the $100/year student credit rather than free VM hours.