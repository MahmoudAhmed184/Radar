# Fixtures and live probe results

This directory stores 45 offline fixtures used by `radar-core`, `radar-server`, and `radar-desktop` tests.

Regenerate the file list and count:

```sh
find fixtures -type f ! -name README.md | sort
find fixtures -type f ! -name README.md | wc -l
```

## Live probe results (Dec 27, 2026)

On Dec 27, 2026, each marketplace was probed from a residential IP with a single plain HTTP GET using `wreq 0.16.5` and `wreq-util 0.2.1` (`Profile::Chrome149`, no headless browser, no challenge solving, no retries):

```sh
cargo run -p radar-core --example probe_live
```

| Platform | Endpoint | Status | Server header | Bytes | Result |
| --- | --- | --- | --- | --- | --- |
| **Mostaql** | `https://mostaql.com/projects` | `200` | `nginx` | 167,546 | Live HTML captured |
| **Khamsat** | `https://khamsat.com/requests` | `200` | `nginx` | 72,075 | Live HTML captured |
| **Nafezly** | `https://nafezly.com/projects` | `200` | `cloudflare` | 350,852 | Live HTML captured |
| **Kafiil** | `https://kafiil.com/projects` | `200` | `cloudflare` | 190,163 | Live HTML captured |

When plain HTTP hits an anti-bot challenge on datacenter IPs (for example, HTTP `202` from AWS WAF on Mostaql and Khamsat), the optional on-demand `moli` headless browser fallback imports verified cookies and recovers to HTTP `200`. On the live server with `moli` enabled, all four marketplaces report `last_http_status: 200` with zero consecutive HTTP failures. The scraper also applies per-platform exponential backoff and raises a health warning after 3 consecutive blocks; **Local** mode in **Settings > Server** (or per-platform toggles in **Settings > Sources**) remains available if a server IP stays blocked.

The initial Dec 22, 2026 probe (`Profile::Chrome136` from a probe VM without `moli`) saw AWS WAF HTTP `202` on Mostaql and Khamsat, Cloudflare HTTP `403` on Nafezly, and HTTP `200` on Kafiil.

## Client profile auth probe results (Dec 29, 2026)

Each marketplace's `/u/` or `/user/` profile endpoint was checked with both unauthenticated HTTP / incognito browser and an authenticated browser session (`#89`):

| Platform | Profile URL | Public HTTP / Unauth Browser | Auth Fetch (`bridge`) | Project Detail Owner Link |
| --- | --- | --- | --- | --- |
| **Khamsat** | `https://khamsat.com/user/<id>` | **Public** (full `#stats` & `#verifications` visible logged out in incognito; plain `curl` may hit AWS WAF `202`) | Supported fallback if WAF-blocked | Open request pages omit `href` on `<a class="user-link">`; used when present |
| **Kafiil** | `https://kafiil.com/u/<id>` | **Public** (`HTTP 200`, 70,922 bytes, stats, buyer level, ratings, verifications) | Not required | Exposed on listings and detail pages |
| **Nafezly** | `https://nafezly.com/u/<id>` | **Public** (`HTTP 200`, 121,976 bytes, stats, completion rate, projects count, badges) | Not required | Open project pages gate owner via `javascript:void(0)` `.js-profile-app-gate`; used when present |
| **Mostaql** | `https://mostaql.com/u/<id>` | **Auth required** (`HTTP 401`, login-gated: `يجب تسجيل الدخول لتتمكن من عرض الحساب`) | **Required** (`#user-stats`, `#profile-stats`, country, last seen) | Open project pages omit `/u/<id>` link; used when present and inline card lacks profile fields |

## Authenticated freelancer profile & sync route probes (Dec 29, 2026)

Each signed-in marketplace account was inspected on Dec 29, 2026 for `#90` to verify handle extraction, own freelancer profile markup, unused `auth_fetch` routes, and Khamsat off-Radar proposal discovery:

| Platform | Endpoint | Status | Finding |
| --- | --- | --- | --- |
| **Mostaql** | `https://mostaql.com/` | `200` | Signed-in handle in `.hsoub-dropdown-item-link[href*="/u/"]`, `.hsoub-sidebar-menu-item-link[href*="/u/"]`, and `.profile__card`; `#project-states-panel` exposes available bids and `dashboard/bids?status=processing` active count |
| **Mostaql** | `https://mostaql.com/u/<you>` & `/portfolio` | `200` | Exposes specialization (`.go-back-label`), title (`.profile-title a`), bio (`#about_content .carda__content`), skills (`#user_skills ul.skills li.skills__item a.tag bdi`), and portfolio cards (`.postcard__title a`) |
| **Mostaql** | `https://mostaql.com/dashboard/bids?status=processing` | `200` | Returns HTML `table.bids-table` with `Accept: text/html` (the extension's default header) and JSON `{"collection":[],"pager":null,"count":0}` with `Accept: application/json` + `X-Requested-With: XMLHttpRequest`; queried directly whenever homepage HTML omits active project counts |
| **Khamsat** | `https://khamsat.com/user/<you>` & `/services` | `200` | Header exposes signed-in handle (`dropdown-head` / `خدماتي`), title (`.profile-facts`), bio (`#profile-bio .folded-text`), service cards (`#services .service-card`), and live `#categories-menu h3 a` slug→Arabic category mapping |
| **Khamsat** | `https://khamsat.com/notifications` | `200` | Authenticated activity page; returned 0 `/requests/` links on the probe account (service activation/rejection notices only). Added exact read-only `/notifications` prefix to `auth_fetch` allowlist for best-effort request link discovery |
| **Khamsat** | `/user/<you>/activity`, `/user/<you>/requests`, `/user/<you>/comments`, `/user/<you>/replies`, `/community/requests/my`, `/requests/my`, `/requests/sent`, `/my-requests`, `/bids`, `/proposals`, `/seller/requests`, `/seller/proposals` | `404` | No dedicated off-Radar sent-proposals listing route exists on Khamsat; `/requests?scope=mine` ignores the query parameter and returns the public list; `/messenger?show=orders` and `?show=purchases` list service orders only |
| **Nafezly** | `https://nafezly.com/` | `200` | Signed-in handle in `a[href*="/u/"]` labeled `حسابي الشخصي`; dashboard also exposes `/my/offers/{waiting,underway,rejected,finished}` counts and `/deals/list?self=1&type=service&status=pending` |
| **Nafezly** | `https://nafezly.com/u/<you>` & `/portfolio` | `200` | Exposes title (`#main-content h3.kufi`), full bio (`.bio-old`, avoiding hidden `.bio-new` textarea), skills (`#profile-stats a[href*="/freelancers/skill/"]`), and portfolio cards inside `#main-content` (excluding header notification links) |
| **Nafezly** | `https://nafezly.com/my/projects/all` | `200` | **Buyer-only** ("لأصحاب المشاريع: المشاريع هي المهام التي تحتاج أن ينجزها لك أحد المستقلين") — intentionally not queried by freelancer proposal sync |
| **Nafezly** | `https://nafezly.com/deals/list?self=2&type=all` | `200` | Lists buyer and freelancer deals across projects and services (`self=1&type=project`, `status=pending/done/canceled`); returned empty state on probe account and cross-checked during proposal sync |
| **Kafiil** | `https://kafiil.com/` & `/project/my-bids` | `200` | Both expose signed-in handle in `a.link[href*="/u/"]` (`الملف الشخصي`) and `.user-info-column .name a.black-anchor[href*="/u/"]` (no `"/"` allowlist widening needed for Kafiil) |
| **Kafiil** | `https://kafiil.com/u/<you>` & `/portfolios` | `200` | Exposes specialty (`.dashboard-sidebar-tag .theme-color`), title (`.user-info-column p.info-content`), full bio (`.col-12.col-lg-9 .block .desc-font`, avoiding truncated sidebar summary), skills (`.hashtags a.hashtag`), and portfolio cards (`.transformer-area .service-slider-box a.desc`) |

## Public RSS feed probe results (Dec 29, 2026)

| Platform | Endpoint | Live `wreq` / browser result | Format & findings |
| --- | --- | --- | --- |
| **Mostaql** | `https://mostaql.com/rss` | `wreq` `HTTP 200` (`nginx`, 18,278 bytes, 20 items); browser `HTTP 200` (`text/xml; charset=utf-8`, 17,769 bytes, 20 items); plain `curl` got `403` from `awselb/2.0` | `<link>` uses `https://mostaql.com/go/<id>` (redirects `200` to `/project/<id>-...`, identical destination to `/project/<id>`). Descriptions are plain text and truncated with `...` on long projects. RFC 2822 `pubDate`. |
| **Nafezly** | `https://nafezly.com/feed` | `wreq` `HTTP 200` (`cloudflare`, 32,395 bytes, 20 items); plain HTTP `200` (`text/xml; charset=UTF-8`, 31,069 bytes, 20 items) | Leading blank line before `<?xml ...?>` declaration. `<link>` uses `https://nafezly.com/project/<id>-<percent-encoded-slug>`. Descriptions contain full plain-text project details. RFC 2822 `pubDate`. |

## Fixture inventory (45 files)

All HTML fixtures are sanitized to contain no `<script>` tags (enforced by CI).

### Bridge protocol (1 file)

- `bridge/messages.json`: sample `protocol_version: 1` loopback WebSocket bridge envelopes verified by `crates/radar-core/tests/bridge_contract_tests.rs`.

### Mostaql (13 files)

- `mostaql/list.html`: modern project listing rows (`tr.project-row`), derived from `MahmoudAhmed184/Rasid`.
- `mostaql/rss.xml`: sanitized RSS 2.0 feed captured from `https://mostaql.com/rss` on 2026-12-29 (5 items: `/go/<id>` links, truncated and full descriptions, RFC 2822 `pubDate`).
- `mostaql/detail.html`: project detail metadata (`.meta-row`), derived from `MahmoudAhmed184/Rasid`.
- `mostaql/detail_client_card.html`: project detail page with client metrics card used by `scoring_tests.rs` and `scoring_e2e_and_ui_tests.rs`.
- `mostaql/detail_recurring.html`: sanitized recurring contract detail page captured on 2026-12-25.
- `mostaql/profile.html`: sanitized authenticated client profile page (`/u/<id>`) captured on 2026-12-29.
- `mostaql/dashboard.html`: sanitized signed-in dashboard header and `#project-states-panel` captured on 2026-12-29.
- `mostaql/own_profile.html`: sanitized freelancer own profile (`/u/<you>`) captured on 2026-12-29.
- `mostaql/own_portfolio.html`: sanitized freelancer portfolio grid (`/u/<you>/portfolio`) captured on 2026-12-29.
- `mostaql/dashboard_bids_processing.json`: sanitized JSON response from `/dashboard/bids?status=processing` captured on 2026-12-29.
- `mostaql/dashboard_bids_processing.html`: sanitized HTML response from `/dashboard/bids?status=processing` captured on 2026-12-29.
- `mostaql_dashboard_bids_page1.json`: sample `/dashboard/bids` JSON response used by `ui_applications_tests.rs`.
- `mostaql_homepage_quota.html`: sample dashboard quota HTML snippet used by `ui_applications_tests.rs`.

### Khamsat (8 files)

- `khamsat/list.html`: `/requests` listing (`<ol id="topics">`), derived from `deved234/rased`.
- `khamsat/detail.html`: request detail page, derived from `MahmoudAhmed184/Rasid`.
- `khamsat/detail_closed.html`: sanitized closed request (`612000`) captured on 2026-12-25.
- `khamsat/profile.html`: sanitized user profile page (`/user/<id>`) captured on 2026-12-29.
- `khamsat/own_profile.html`: sanitized freelancer own profile (`/user/<you>`) captured on 2026-12-29.
- `khamsat/own_services.html`: sanitized freelancer services and `#categories-menu` (`/user/<you>/services`) captured on 2026-12-29.
- `khamsat/notifications.html`: sanitized authenticated notifications list (`/notifications`) captured on 2026-12-29.
- `khamsat_request_proposals.html`: sample user request proposals page used by `ui_applications_tests.rs`.

### Nafezly (11 files)

- `nafezly/list.html`: project listing, derived from `MahmoudAhmed184/Rasid`.
- `nafezly/feed.xml`: sanitized RSS 2.0 feed captured from `https://nafezly.com/feed` on 2026-12-29 (5 items: leading blank line before XML declaration, `/project/<id>-...` links, full descriptions, RFC 2822 `pubDate`).
- `nafezly/detail.html`: project detail page, derived from `MahmoudAhmed184/Rasid`.
- `nafezly/detail_forbidden_403.html`: sanitized private/removed HTTP `403` error page captured from `https://nafezly.com/project/60700` (identical heading verified on `/project/100`) on 2026-12-29.
- `nafezly/profile.html`: sanitized user profile page (`/u/<id>`) captured on 2026-12-29.
- `nafezly/dashboard.html`: sanitized signed-in dashboard header, offer bucket counts, and service deal counters captured on 2026-12-29.
- `nafezly/own_profile.html`: sanitized freelancer own profile (`/u/<you>`) captured on 2026-12-29.
- `nafezly/own_portfolio.html`: sanitized freelancer portfolio grid (`/u/<you>/portfolio`) including a header notification duplicate for scoping tests, captured on 2026-12-29.
- `nafezly/my_projects_all.html`: sanitized buyer-only `/my/projects/all` empty state captured on 2026-12-29.
- `nafezly/deals_list.html`: sanitized `/deals/list?self=2&type=all` filter nav and empty state captured on 2026-12-29.
- `nafezly_my_offers.html`: sample submitted offers page used by `ui_applications_tests.rs`.

### Kafiil (12 files)

- `kafiil/list.html`: sanitized listing captured from `https://kafiil.com/projects` on 2026-12-22.
- `kafiil/detail.html`: sanitized detail page captured from `https://kafiil.com/project/26920` on 2026-12-22.
- `kafiil/detail_completed.html`: sanitized completed project (`26886`) captured on 2026-12-25.
- `kafiil/detail_in_progress.html`: sanitized in-progress project (`23831`) captured on 2026-12-25.
- `kafiil/detail_cancelled.html`: sanitized cancelled project (`26500`) captured on 2026-12-25.
- `kafiil/detail_forbidden_403.html`: sanitized private/removed HTTP `403` error page captured from `https://kafiil.com/project/26998` (identical heading verified on `/project/26994`) on 2026-12-29.
- `kafiil/profile.html`: sanitized verified/rated user profile page (`/u/<id>`) captured on 2026-12-29.
- `kafiil/profile_new.html`: sanitized new unverified buyer profile page (`/u/<id>`) captured on 2026-12-29.
- `kafiil/dashboard.html`: sanitized signed-in dashboard header and quota boxes captured on 2026-12-29.
- `kafiil/own_profile.html`: sanitized freelancer own profile (`/u/<you>`) captured on 2026-12-29.
- `kafiil/own_portfolios.html`: sanitized freelancer portfolio grid (`/u/<you>/portfolios`) captured on 2026-12-29.
- `kafiil_my_bids.html`: sample submitted bids page used by `ui_applications_tests.rs`.
