# HTML Fixtures & Live Probe Results (Dec 22, 2026)

Every platform was probed with a single plain HTTP GET using `wreq 0.16.5` + `wreq-util 0.2.1` (`Profile::Chrome136` TLS/JA3/JA4 + HTTP/2 emulation, no headless browser, no challenge solving):

```sh
cargo run -p radar-core --example probe_live
```

## Live Probe Outcomes

| Platform | Endpoint | Status | Server / WAF Header | Bytes | Result |
| --- | --- | --- | --- | --- | --- |
| **Mostaql** | `https://mostaql.com/projects` | `202` | `server: awselb/2.0`, `x-amzn-waf-action: challenge` | 2,387 | **Blocked** (AWS WAF JS challenge) |
| **Khamsat** | `https://khamsat.com/requests` (moved from `/community/requests`) | `202` | `server: awselb/2.0`, `x-amzn-waf-action: challenge` | 2,387 | **Blocked** (AWS WAF JS challenge) |
| **Nafezly** | `https://nafezly.com/projects` | `403` | `server: cloudflare`, `cf-mitigated: challenge` | 5,854 | **Blocked** (Cloudflare "Just a moment..." challenge) |
| **Kafiil** | `https://kafiil.com/projects` | `200` | `server: cloudflare` (no challenge) | 190,736 | **Live HTML captured** |

## Fixture Provenance

- `kafiil/list.html`, `kafiil/detail.html`: Captured directly from live `https://kafiil.com/projects` and `https://kafiil.com/project/26920` on 2026-12-22, sanitized to strip `<script>`, `<style>`, comments, avatar URLs, profile URLs, user display names, and competing bid sections.
- `mostaql/list.html`, `mostaql/detail.html`: Derived from `MahmoudAhmed184/Rasid` (`tests/fixtures/mostaql/listing-modern.html` and `tests/fixtures/mostaql/project.html`), matching live Mostaql project rows (`tr.project-row`) and metadata rows (`.meta-row`).
- `khamsat/list.html`, `khamsat/detail.html`: `list.html` derived from `deved234/rased` (`tests/fixtures/khamsat-requests-2026-12.html`, Dec 2026 `<ol id="topics">` markup); `detail.html` derived from `MahmoudAhmed184/Rasid` (`tests/fixtures/khamsat/project.html`).
- `nafezly/list.html`, `nafezly/detail.html`: Derived from `MahmoudAhmed184/Rasid` (`tests/fixtures/nafezly/listing.html` and `tests/fixtures/nafezly/project.html`).
- `mostaql/detail_recurring.html`: Sanitized from live Mostaql recurring contract (`نوع المشروع: عقد متجدد`, `يتجدد كل: شهر`, `.profile_card` `مالك` role) captured via authenticated browser session on 2026-12-25.
- `kafiil/detail_completed.html`, `kafiil/detail_in_progress.html`, `kafiil/detail_cancelled.html`: Sanitized from live Kafiil detail pages (`26886` completed with `إكتمل فى`, `23831` in-progress with `تم بدأ العمل`, `26500` cancelled with `.steps .step.current.active.closed` `تم الإلغاء` and `صاحب المشروع` owner block) captured via authenticated browser session on 2026-12-25.
- `khamsat/detail_closed.html`: Sanitized from live Khamsat closed request (`612000`, `p.topic-facts span.row-label` `مغلق` and `p.topic-facts a.user-link`) captured via authenticated browser session on 2026-12-25.

The scraper engine detects all three anti-bot gates (`403`, `429`, `202 x-amzn-waf-action`, `cf-mitigated`, and Cloudflare challenge body markers), applies exponential backoff per platform, and emits a **Scraper Health Warning** after 3 consecutive blocks so the user can switch blocked platforms to local residential-IP fallback in Settings & Health.
