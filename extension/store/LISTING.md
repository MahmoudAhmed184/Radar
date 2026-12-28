# Radar Companion — Store Listing & Permission Justifications

This document contains the canonical metadata, descriptions, and permission justifications used for **Chrome Web Store** and **Firefox Add-ons (AMO)** submissions.

## Basic Metadata

- **Name:** Radar Companion
- **Short name:** Radar
- **Firefox Add-on ID:** `radar-companion@dev.radar.desktop`
- **Category:** Productivity / Workflow & Planning
- **Homepage / Source:** <https://github.com/MahmoudAhmed184/Radar>
- **Support URL:** <https://github.com/MahmoudAhmed184/Radar/issues>
- **Privacy Policy URL:** <https://github.com/MahmoudAhmed184/Radar/blob/main/extension/store/PRIVACY.md>

## Short Description (≤ 132 characters)

> Local loopback bridge companion for drafting and prefilling freelance proposals with the Radar desktop application.

## Detailed Description

Radar Companion connects your browser to the **Radar** desktop application over a secure, token-authenticated local loopback WebSocket (`ws://127.0.0.1:8788`).

### What it does
- **AI Proposal Drafting Bridge:** Sends prompts from Radar Desktop to your already-signed-in Claude, ChatGPT, or Gemini browser tab and returns the generated draft directly to the Radar composer—no separate API key required.
- **Proposal Form Prefill:** Opens a freelance project page on Mostaql, Khamsat, Nafezly, or Kafiil and fills in your drafted proposal text, bid amount, and delivery timeframe for you to review. Radar Companion **never** auto-submits proposals.
- **Authenticated Bid & Quota Sync:** Performs user-initiated, read-only `GET` requests against an explicit per-marketplace path allowlist so Radar Desktop can reflect your active bids and remaining proposal quota.

### Privacy & Security First
- **100% local communication:** Only connects to `127.0.0.1` on your own machine using a pairing token stored in your OS keyring.
- **Zero telemetry:** No analytics, no tracking, and no remote servers operated by the developer.
- **Opt-in site access:** All AI and marketplace site permissions are optional and granted explicitly by you from the extension popup.

> **Note:** Requires the [Radar Desktop](https://github.com/MahmoudAhmed184/Radar) application running locally on Linux, Windows, or macOS.

## Single-Purpose Statement (Chrome Web Store)

> Radar Companion has a single purpose: acting as a local loopback (`127.0.0.1`) bridge between the Radar desktop application and user-authorized browser tabs to assist freelancers with drafting proposals, prefilling proposal forms for manual review, and syncing their own bid/quota status.

## Permission Justifications

### Required Permissions

| Permission | Justification |
| --- | --- |
| `storage` | Persists the local loopback port (default `8788`), user-entered pairing bearer token, and short-lived pending autofill/bridge task state (5-minute TTL) in `storage.local`. |
| `scripting` | Injects the extension's bundled `ai-bridge.js` and `autofill-bridge.js` scripts on demand into user-authorized AI chat tabs or marketplace project tabs when the user initiates a draft or prefill from Radar Desktop. No remote code is ever fetched or executed. |
| `alarms` | Schedules Manifest V3 service-worker keepalive checks (20-second interval) and periodic cleanup of expired pending autofill payloads so the local loopback WebSocket bridge stays responsive without busy-looping. |
| `host_permissions: ["http://127.0.0.1/*"]` | Required to open and maintain the local loopback WebSocket connection (`ws://127.0.0.1:<port>`) to the Radar desktop application running on the same computer. No external hosts are included in required `host_permissions`. |

### Optional Host Permissions (`optional_host_permissions`)

All third-party hosts are **optional** and requested only when the user clicks **Grant AI sites**, **Grant marketplaces**, or **Grant all** in the extension popup:

| Host Patterns | Justification |
| --- | --- |
| `https://claude.ai/*`, `https://chatgpt.com/*`, `https://chat.openai.com/*`, `https://gemini.google.com/*` | Allows injecting `ai-bridge.js` into an existing or newly opened AI chat tab to insert the user's prompt and read back the completed draft over the local bridge. |
| `https://mostaql.com/*`, `https://khamsat.com/*`, `https://nafezly.com/*`, `https://kafiil.com/*` | Allows injecting `autofill-bridge.js` to prefill proposal forms (never auto-submitting) and running read-only allowlisted `GET` fetches (`auth_fetch`) to sync the user's own bid status and remaining quotas. |

## Remote Code Declaration

Radar Companion does **not** use remotely hosted code. All JavaScript and CSS is bundled at build time via WXT + Vite from TypeScript sources in `extension/`.

## Visual Assets

Located in `extension/store/assets/`:

- `promo-small-440x280.png` — Chrome Web Store small promo tile (`440×280` PNG).
- `promo-marquee-1400x560.png` — Chrome Web Store marquee promo tile (`1400×560` PNG).
- `screenshot-popup-1280x800.png` — Extension popup showing loopback bridge pairing & opt-in site permissions (`1280×800` PNG).
- `screenshot-connections-1280x800.png` — Radar Desktop **Settings → Connections** showing the loopback WebSocket bridge controls (`1280×800` PNG).
