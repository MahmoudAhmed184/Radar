# Radar Companion — Store Reviewer Testing & Source Build Guide

This guide helps **Chrome Web Store** and **Firefox Add-ons (AMO)** reviewers verify Radar Companion's behavior and reproduce the bundled Firefox MV3 archive from source.

## 1. Reproducible Build from Source (Firefox AMO Review)

The `-sources.zip` archive uploaded to AMO is generated directly by WXT (`wxt zip -b firefox --mv3`) from the `extension/` directory.

### Prerequisites
- **Node.js:** `>= 24` (tested with Node 24 LTS)
- **pnpm:** `12.30.1` (pinned in `package.json` `packageManager` field; `corepack enable` or `npm i -g pnpm@12.30.1`)

### Build Steps
```sh
# 1. Extract radar-extension-<version>-sources.zip into an empty directory and cd into it
pnpm install --frozen-lockfile

# 2. Optional verification
pnpm run typecheck

# 3. Build the exact Firefox MV3 bundle
pnpm run build:firefox
```

The built Firefox Manifest V3 bundle is written to `dist/firefox-mv3/` and matches the uploaded `radar-extension-<version>-firefox-mv3.zip`.

No code is fetched at runtime, no `eval`/`new Function` is used, and all TypeScript sources are compiled by Vite/Rolldown via WXT (`wxt.config.ts`).

## 2. How the Local Desktop Bridge Works

Radar Companion is a client for the local **Radar Desktop** application (`ws://127.0.0.1:8788` by default).

1. **Zero external servers:** The extension only initiates outbound WebSocket connections to `ws://127.0.0.1:<port>`.
2. **Origin & token authentication:**
   - Radar Desktop generates a random bearer pairing token stored in the OS system keyring (`radar-bridge-token`).
   - On connection, the extension sends `{ "kind": "auth", "protocol_version": 1, "token": "<token>" }`.
   - Radar Desktop verifies the token in constant time, validates that the WebSocket `Origin` header is a `chrome-extension://` or `moz-extension://` origin, and pins the first paired extension origin.
   - If the token is invalid or missing, Radar Desktop closes the socket with custom close code `4002` (`BRIDGE_CLOSE_AUTH_FAILED`).
3. **Opt-in host permissions:**
   - On first install, the extension has **no** access to any website except `http://127.0.0.1/*`.
   - Opening the extension popup displays **Site Permissions** with buttons to grant AI chat hosts or freelance marketplace hosts individually or in groups via `permissions.request(...)`.

## 3. Testing Without Installing Radar Desktop

Reviewers can verify the UI, permission flow, and loopback authentication handshake using either Radar Desktop (pre-built binaries on [GitHub Releases](https://github.com/MahmoudAhmed184/Radar/releases)) or a minimal local WebSocket echo/auth stub:

1. Load the extension and click the **Radar Companion** toolbar icon.
   - Confirm the status pill shows **Disconnected**, **Pending tasks: 0**, **Port: 8788**, and all optional site permissions show **Not granted**.
2. Click **Grant AI sites** or **Grant marketplaces** to verify browser optional-permission prompts and status updates in the popup.
3. Enter a local test port and token (for example, `8788` and `test-token`) and click **Save & Connect**.
   - Without a local bridge running, the extension cleanly reports a local loopback connection failure in the **Last error** card and makes zero external network requests (verifiable in the browser Network / Service Worker DevTools).
4. With Radar Desktop running (open **Settings → Connections**, enable **Loopback WebSocket bridge**, click **Copy token**), paste the token into the extension popup and click **Save & Connect**.
   - Both the extension popup and Radar Desktop **Settings → Connections** transition to **Connected** and display the paired extension origin.

## 4. Safety Guarantees

- **No auto-submission:** `autofill-bridge.js` fills proposal form fields only when the user explicitly clicks **Prefill** in Radar Desktop and never clicks any submit button on a marketplace page.
- **Strict `auth_fetch` allowlist:** `src/entities/marketplace/auth-fetch.ts` enforces HTTPS-only, `GET`-only, exact hostname matching, path-traversal rejection, and a per-platform path prefix allowlist matching `crates/radar-core/src/bridge_protocol.rs`.
- **Zero telemetry:** No analytics, tracking, or remote endpoints exist anywhere in the codebase.
