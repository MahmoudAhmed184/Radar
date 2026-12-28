# Bridge Protocol Compatibility Policy (`BRIDGE_PROTOCOL_VERSION`)

Because Chrome Web Store and Firefox Add-ons (AMO) deliver extension updates **automatically**—independently of when a user upgrades their `radar-desktop` binary—any breaking change to the loopback WebSocket bridge protocol would break existing desktop installations.

This document defines the compatibility contract between:

- `crates/radar-core/src/bridge_protocol.rs` (`pub const BRIDGE_PROTOCOL_VERSION: u32 = 1`)
- `extension/src/bridge/protocol.ts` (`export const BRIDGE_PROTOCOL_VERSION = 1`)
- `crates/radar-desktop/src/bridge.rs` (strict `protocol_version != BRIDGE_PROTOCOL_VERSION` check during `auth` handshake, rejecting mismatches with `BRIDGE_CLOSE_AUTH_FAILED = 4002`)

## Current Protocol Version

- **`BRIDGE_PROTOCOL_VERSION = 1`**
- Verified by:
  - `extension/tests/manifest.test.ts` (asserts `extension/src/bridge/protocol.ts` matches `crates/radar-core/src/bridge_protocol.rs`)
  - `extension/tests/bridge-and-url.test.ts` and `crates/radar-core` golden fixture tests (`fixtures/bridge/messages.json`)

## Compatibility Rules for Store-Published Extensions

1. **Additive-only changes within `v1`:**
   - New optional fields on `Command`, `AiGeneratePayload`, `AuthFetchPayload`, `AutofillProposalPayload`, or `*Result` messages MUST use `#[serde(default, skip_serializing_if = "Option::is_none")]` (or `Not::not` for booleans) in Rust and optional (`?`) properties in TypeScript.
   - Never rename, remove, or change the type of an existing field or `kind` discriminator in `v1`.
   - Never rely on an older `radar-desktop` binary sending a newly added optional field; always provide a safe default in the extension.
   - Never require an older extension to return a newly added optional result field; always treat it as optional in `radar-desktop`.

2. **Do not bump `BRIDGE_PROTOCOL_VERSION` casually:**
   - `crates/radar-desktop/src/bridge.rs` enforces strict equality (`if protocol_version != BRIDGE_PROTOCOL_VERSION`) on the `auth` handshake.
   - If the extension alone were updated to send `protocol_version: 2`, every deployed `radar-desktop` expecting `1` would immediately reject the extension with close code `4002` (`Protocol version mismatch`) upon receiving the automatic store update.

3. **How to perform a future breaking protocol upgrade (`v1` → `v2`):**
   - **Phase 1 (Desktop dual-version support):** Ship a `radar-desktop` release that accepts both `v1` and `v2` (negotiating the highest mutually supported version in `auth_ok`) while keeping the extension on `v1`.
   - **Phase 2 (Extension fallback negotiation):** Update the extension to attempt `v2` and automatically fall back to `v1` if `auth_error` reports a version mismatch, so users on older desktop binaries continue working seamlessly.
   - **Phase 3 (Deprecation):** Only remove `v1` support after an explicit deprecation window and major release notice.

## Release Version Parity

- On every PR (`ci.yml` → `hygiene`) and release tag (`release.yml` and `publish-extension.yml`), CI verifies that `extension/package.json`'s `version` matches `[workspace.package].version` in `Cargo.toml` (and on stable `vX.Y.Z` tags, matches the tag without the leading `v`).
- Store manifests only accept dot-separated numeric versions (`X.Y.Z`). Prerelease tags such as `v0.6.1-alpha.1` build GitHub Release sideload archives only and do **not** publish to Chrome Web Store or Firefox AMO.
