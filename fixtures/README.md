# Fixtures and live probe results

This directory stores 27 offline fixtures used by `radar-core`, `radar-server`, and `radar-desktop` tests.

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

## Fixture inventory (27 files)

All HTML fixtures are sanitized to contain no `<script>` tags (enforced by CI).

### Bridge protocol (1 file)

- `bridge/messages.json`: sample `protocol_version: 1` loopback WebSocket bridge envelopes verified by `crates/radar-core/tests/bridge_contract_tests.rs`.

### Mostaql (7 files)

- `mostaql/list.html`: modern project listing rows (`tr.project-row`), derived from `MahmoudAhmed184/Rasid`.
- `mostaql/detail.html`: project detail metadata (`.meta-row`), derived from `MahmoudAhmed184/Rasid`.
- `mostaql/detail_client_card.html`: project detail page with client metrics card used by `scoring_tests.rs` and `scoring_e2e_and_ui_tests.rs`.
- `mostaql/detail_recurring.html`: sanitized recurring contract detail page captured on 2026-12-25.
- `mostaql/profile.html`: sanitized authenticated client profile page (`/u/<id>`) captured on 2026-12-29.
- `mostaql_dashboard_bids_page1.json`: sample `/dashboard/bids` JSON response used by `ui_applications_tests.rs`.
- `mostaql_homepage_quota.html`: sample dashboard quota HTML snippet used by `ui_applications_tests.rs`.

### Khamsat (5 files)

- `khamsat/list.html`: `/requests` listing (`<ol id="topics">`), derived from `deved234/rased`.
- `khamsat/detail.html`: request detail page, derived from `MahmoudAhmed184/Rasid`.
- `khamsat/detail_closed.html`: sanitized closed request (`612000`) captured on 2026-12-25.
- `khamsat/profile.html`: sanitized user profile page (`/user/<id>`) captured on 2026-12-29.
- `khamsat_request_proposals.html`: sample user request proposals page used by `ui_applications_tests.rs`.

### Nafezly (5 files)

- `nafezly/list.html`: project listing, derived from `MahmoudAhmed184/Rasid`.
- `nafezly/detail.html`: project detail page, derived from `MahmoudAhmed184/Rasid`.
- `nafezly/detail_forbidden_403.html`: sanitized private/removed HTTP `403` error page captured from `https://nafezly.com/project/60700` (identical heading verified on `/project/100`) on 2026-12-29.
- `nafezly/profile.html`: sanitized user profile page (`/u/<id>`) captured on 2026-12-29.
- `nafezly_my_offers.html`: sample submitted offers page used by `ui_applications_tests.rs`.

### Kafiil (9 files)

- `kafiil/list.html`: sanitized listing captured from `https://kafiil.com/projects` on 2026-12-22.
- `kafiil/detail.html`: sanitized detail page captured from `https://kafiil.com/project/26920` on 2026-12-22.
- `kafiil/detail_completed.html`: sanitized completed project (`26886`) captured on 2026-12-25.
- `kafiil/detail_in_progress.html`: sanitized in-progress project (`23831`) captured on 2026-12-25.
- `kafiil/detail_cancelled.html`: sanitized cancelled project (`26500`) captured on 2026-12-25.
- `kafiil/detail_forbidden_403.html`: sanitized private/removed HTTP `403` error page captured from `https://kafiil.com/project/26998` (identical heading verified on `/project/26994`) on 2026-12-29.
- `kafiil/profile.html`: sanitized verified/rated user profile page (`/u/<id>`) captured on 2026-12-29.
- `kafiil/profile_new.html`: sanitized new unverified buyer profile page (`/u/<id>`) captured on 2026-12-29.
- `kafiil_my_bids.html`: sample submitted bids page used by `ui_applications_tests.rs`.
