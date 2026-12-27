# Fixtures and live probe results

This directory stores 20 offline fixtures (`1,388` lines total, excluding this file) used by `radar-core`, `radar-server`, and `radar-desktop` tests.

Regenerate the file list and count:

```sh
find fixtures -type f ! -name README.md | sort
find fixtures -type f ! -name README.md | wc -l
```

## Live probe results (Dec 22, 2026)

On Dec 22, 2026, each marketplace was probed with a single plain HTTP GET using `wreq 0.16.5` and `wreq-util 0.2.1` (`Profile::Chrome136`, no headless browser, no challenge solving). Current `WreqTransport::chrome_default()` and `probe_live` use `Profile::Chrome149`:

```sh
cargo run -p radar-core --example probe_live
```

| Platform | Endpoint | Status | Server or WAF header | Bytes | Result |
| --- | --- | --- | --- | --- | --- |
| **Mostaql** | `https://mostaql.com/projects` | `202` | `server: awselb/2.0`, `x-amzn-waf-action: challenge` | 2,387 | Blocked (AWS WAF JS challenge) |
| **Khamsat** | `https://khamsat.com/requests` | `202` | `server: awselb/2.0`, `x-amzn-waf-action: challenge` | 2,387 | Blocked (AWS WAF JS challenge) |
| **Nafezly** | `https://nafezly.com/projects` | `403` | `server: cloudflare`, `cf-mitigated: challenge` | 5,854 | Blocked (Cloudflare challenge) |
| **Kafiil** | `https://kafiil.com/projects` | `200` | `server: cloudflare` (no challenge) | 190,736 | Live HTML captured |

The scraper detects HTTP `403`, `429`, and `202`, `x-amzn-waf-action`, `cf-mitigated`, and challenge markers with single-pass compiled regexes, applies per-platform exponential backoff, and raises a health warning after 3 consecutive blocks. Switch blocked platforms to **Local** mode in **Settings > Server** (or toggle individual platforms in **Settings > Sources**) to use the desktop residential IP.

## Fixture inventory (20 files)

All HTML fixtures are sanitized to contain no `<script>` tags (enforced by CI).

### Bridge protocol (1 file)

- `bridge/messages.json`: sample `protocol_version: 1` loopback WebSocket bridge envelopes verified by `crates/radar-core/tests/bridge_contract_tests.rs`.

### Mostaql (6 files)

- `mostaql/list.html`: modern project listing rows (`tr.project-row`), derived from `MahmoudAhmed184/Rasid`.
- `mostaql/detail.html`: project detail metadata (`.meta-row`), derived from `MahmoudAhmed184/Rasid`.
- `mostaql/detail_client_card.html`: project detail page with client metrics card used by `scoring_tests.rs` and `scoring_e2e_and_ui_tests.rs`.
- `mostaql/detail_recurring.html`: sanitized recurring contract detail page captured on 2026-12-25.
- `mostaql_dashboard_bids_page1.json`: sample `/dashboard/bids` JSON response used by `ui_applications_tests.rs`.
- `mostaql_homepage_quota.html`: sample dashboard quota HTML snippet used by `ui_applications_tests.rs`.

### Khamsat (4 files)

- `khamsat/list.html`: `/requests` listing (`<ol id="topics">`), derived from `deved234/rased`.
- `khamsat/detail.html`: request detail page, derived from `MahmoudAhmed184/Rasid`.
- `khamsat/detail_closed.html`: sanitized closed request (`612000`) captured on 2026-12-25.
- `khamsat_request_proposals.html`: sample user request proposals page used by `ui_applications_tests.rs`.

### Nafezly (3 files)

- `nafezly/list.html`: project listing, derived from `MahmoudAhmed184/Rasid`.
- `nafezly/detail.html`: project detail page, derived from `MahmoudAhmed184/Rasid`.
- `nafezly_my_offers.html`: sample submitted offers page used by `ui_applications_tests.rs`.

### Kafiil (6 files)

- `kafiil/list.html`: sanitized listing captured from `https://kafiil.com/projects` on 2026-12-22.
- `kafiil/detail.html`: sanitized detail page captured from `https://kafiil.com/project/26920` on 2026-12-22.
- `kafiil/detail_completed.html`: sanitized completed project (`26886`) captured on 2026-12-25.
- `kafiil/detail_in_progress.html`: sanitized in-progress project (`23831`) captured on 2026-12-25.
- `kafiil/detail_cancelled.html`: sanitized cancelled project (`26500`) captured on 2026-12-25.
- `kafiil_my_bids.html`: sample submitted bids page used by `ui_applications_tests.rs`.
