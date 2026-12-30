# Radar

Radar monitors freelance job listings on Mostaql, Khamsat (requests), Nafezly, and Kafiil. It splits the work between a headless Rust server over Tailscale and a native cross-platform desktop client for Linux, Windows, and macOS.

**Version:** `v0.1.0-alpha.1` (Rust 2024 edition, `rustc 1.101`).

## Workspace layout

- `crates/radar-core`: shared domain models, boundary traits (`HttpTransport`, `Clock`, `NotificationTraySink`), `WreqTransport`, optional `moli` browser fallback, marketplace parsers, filter engine, Cairo schedule helpers, scoring, prefill math, Gemini client, and bridge protocol types.
- `crates/radar-storage`: SQLite WAL stores (`ServerStore` at `PRAGMA user_version = 5`, `DesktopStore` at `PRAGMA user_version = 20`), FTS5 trigram search, analytics, backups, and settings export and import.
- `crates/radar-server`: headless Axum sync, SSE, tracking, refresh, backup, and control server with zero Rune dependencies.
- `crates/radar-desktop`: native Linux, Windows, and macOS client built on pinned `anomalyco/rune` (`c0c6c65f1516458136389c8c93b66e73a67eea2a`) with OS system tray integration, native desktop notifications, OS system keyring secrets, launch-at-login (`--minimized`) helpers, and a loopback WebSocket bridge (`ws://127.0.0.1:8788`).
- `extension/`: WXT Manifest V3 companion extension built with `pnpm` for Chrome and Firefox.
- `deploy/desktop/`: Linux `.desktop` entry, `hicolor` PNG/SVG icons, Windows `.ico`, macOS `.icns`, `generate-icons.sh`, and user-level `install.sh`.
- `deploy/packaging/`: declarative `nfpm.yaml` (`.rpm`) and AUR `PKGBUILD.tmpl` (`radar-desktop-bin`) packaging manifests.
- `deploy/systemd/`: Linux `radar-server.service` and `radar-desktop.service` (`--minimized` autostart).
- `deploy/windows/`: Win32 application manifest (`PerMonitorV2` DPI awareness, UTF-8 code page) embedded via `crates/radar-desktop/build.rs`.
- `tools/radar-release-tool/`: deterministic `.tar.zst` payload packer, `rune-update` (`fast-diff`) `rnpatch-v1` delta patch generator, and smoke DB seeder.
- `scripts/release/`: glibc 2.31 container build, ELF symbol ceiling check, packaged headless smoke test, `--require-digests` handoff verifier, delta orchestration, `rune-update-sign` manifest signing, OIDC update-service publish, and AUR renderer.
- `.github/workflows/`: cross-platform CI, reusable per-target desktop release builder (`_build-desktop.yml`), multi-channel signed release pipeline (`release.yml`), optional AUR publisher (`publish-aur.yml`), server build (`build-server.yml`), and companion extension store publisher (`publish-extension.yml`).

## Requirements

- Rust `1.101` (pinned in `rust-toolchain.toml` without a hardcoded target triple so native Linux, Windows, and macOS toolchains install automatically).
- Per-OS native build prerequisites for `wreq`'s BoringSSL (`btls-sys`):
  - **Linux**: `build-essential`, `cmake`, `clang`, `libclang-dev`, `perl`, `pkg-config`, plus desktop runtime libraries (`mesa-vulkan-drivers`, `libvulkan1`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libwayland-client0`).
  - **macOS (`aarch64-apple-darwin`)**: Xcode Command Line Tools (`xcode-select --install`) and `cmake`.
  - **Windows (`x86_64-pc-windows-msvc`)**: MSVC Build Tools (Visual Studio Build Tools with C++ workload), LLVM (`libclang`), `cmake`, `nasm`, and Perl (Strawberry Perl).
- Node.js `>=20.19.0` and `pnpm@12.30.1` for `extension/`.
- `rsvg-convert` if you regenerate Linux PNG icons from SVG.

## Common commands

Run workspace tests and clippy:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets --no-deps -- -D warnings
```

Build the headless server binary:

```sh
cargo build --release -p radar-server
```

Render headless desktop snapshots and element trees (debug builds keep `devtools` enabled):

```sh
cargo run -p radar-desktop -- --snap /tmp/radar_snaps/inbox.png --tree /tmp/radar_snaps/inbox.json --scene inbox --settle --size 1280x800
cargo run -p radar-desktop -- --snap /tmp/radar_snaps/filter-form.png --tree /tmp/radar_snaps/filter-form.json --scene filter-form --settle --size 1280x800
cargo run -p radar-desktop -- --snap /tmp/radar_snaps/settings.png --tree /tmp/radar_snaps/settings.json --scene settings --settle --size 1280x800
```

Verify, build, and package the companion extension (Chrome MV3, Firefox MV3, and Firefox AMO `-sources.zip`):

```sh
cd extension
pnpm install --frozen-lockfile
pnpm run typecheck
pnpm test
pnpm run build
pnpm run build:firefox
pnpm run zip
pnpm run zip:firefox
```

## Companion extension installation & store publishing

**Radar Companion** pairs with `radar-desktop` over a token-authenticated local loopback WebSocket (`ws://127.0.0.1:8788`), collects zero telemetry, and requests all AI and marketplace host permissions as opt-in `optional_host_permissions`.

- **Firefox Add-ons (AMO):** [Radar Companion on Firefox Add-ons](https://addons.mozilla.org/firefox/addon/radar-companion/) (`radar-companion@dev.radar.desktop`, automatic updates enabled once initial review approves).
- **Chrome / Chromium (offline sideload):** Download `radar-extension-<tag>-chrome-mv3.zip` from [GitHub Releases](https://github.com/MahmoudAhmed184/Radar/releases/latest) (Chrome Web Store listing optional; workflow activates automatically if `CHROME_*` secrets are added to the `extension-store` environment).
- **Offline sideload fallback (Firefox):** Download `radar-extension-<tag>-firefox-mv3.zip` from [GitHub Releases](https://github.com/MahmoudAhmed184/Radar/releases/latest).

Store submission documentation, privacy policy, permission justifications, visual assets, reviewer build instructions, and the `BRIDGE_PROTOCOL_VERSION` compatibility contract live under [`extension/store/`](extension/store/LISTING.md):

- [extension/store/PRIVACY.md](extension/store/PRIVACY.md) — zero-telemetry local-only privacy policy.
- [extension/store/LISTING.md](extension/store/LISTING.md) — store descriptions, single-purpose statement, and permission justifications.
- [extension/store/REVIEWER_NOTES.md](extension/store/REVIEWER_NOTES.md) — Chrome Web Store / Firefox AMO testing steps and reproducible build-from-source instructions.
- [extension/store/PROTOCOL_COMPATIBILITY.md](extension/store/PROTOCOL_COMPATIBILITY.md) — `BRIDGE_PROTOCOL_VERSION` backward-compatibility policy for automatic store updates.

Automated store submissions run via `.github/workflows/publish-extension.yml` on stable `vX.Y.Z` tags (and manual `workflow_dispatch` with a `dry_run` toggle) using `wxt submit` and credentials stored in the protected `extension-store` GitHub Environment (`CHROME_EXTENSION_ID`, `CHROME_CLIENT_ID`, `CHROME_CLIENT_SECRET`, `CHROME_REFRESH_TOKEN`, `AMO_JWT_ISSUER`, `AMO_JWT_SECRET`).

## Desktop integration and launch at login

`radar-desktop` supports **Launch at login** (`--minimized` zero-GPU tray startup) in **Settings > Appearance** across all three desktop operating systems:

- **Linux**: uses `systemd --user` (`radar-desktop.service`) when installed, or writes an XDG autostart entry at `$XDG_CONFIG_HOME/autostart/dev.radar.desktop.desktop`.
- **macOS**: writes a per-user `LaunchAgent` plist at `~/Library/LaunchAgents/dev.radar.desktop.plist`.
- **Windows**: registers a per-user entry in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

On Linux, you can also install the `.desktop` entry, `hicolor` icons, and `radar-desktop.service` user unit without root:

```sh
# From an extracted desktop release tarball (also installs the radar-desktop binary)
./radar-desktop-<tag>-x86_64-unknown-linux-gnu/install.sh

# From a repository checkout
./deploy/desktop/install.sh

# Optional: use a custom binary path (updates Exec= and ExecStart=)
./deploy/desktop/install.sh --bin-path "$HOME/.local/bin/radar-desktop"

# Enable and start the user service (install.sh does not run this automatically)
systemctl --user daemon-reload
systemctl --user enable --now radar-desktop.service

# Remove dev.radar.desktop.desktop and hicolor icons (keeps DB, config, binary, and unit)
./deploy/desktop/install.sh --uninstall
```

Regenerate Linux `hicolor` PNGs, Windows `.ico`, and macOS `.icns` from `deploy/desktop/hicolor/scalable/apps/dev.radar.desktop.svg`:

```sh
./deploy/desktop/generate-icons.sh
```

## Cross-platform release pipelines & signing environments

`.github/workflows/release.yml` orchestrates native builds via `.github/workflows/_build-desktop.yml` across `stable` (`vX.Y.Z`), `prerelease`/`nightly` (`vX.Y.Z-*`, scheduled, or manual `workflow_dispatch`), and `preview` draft builds (which never mutate `releases/latest` or `services/update`):

- **Linux (`x86_64`, `aarch64`)**: compiled inside `ubuntu:20.04` (glibc 2.31 ceiling verified with `scripts/release/verify-glibc.py`), packaged as `.AppImage` + `.AppImage.zsync`, `.deb`, `.rpm` (`nfpm`), `.tar.gz`, and `.tar.zst`.
- **macOS (`aarch64`, `x86_64`)**: packaged as `.dmg`, `.app.zip`, and `.tar.zst`; `x86_64` smoke-tested under Rosetta on `macos-15`, with isolated Developer ID signing and `xcrun notarytool` notarization/stapling in the `release-sign` GitHub Environment when Apple secrets are configured.
- **Windows (`x86_64`, `aarch64`)**: packaged as `-setup.exe` (`win-setup`), portable `.zip`, optional `.msix`, and `.tar.zst`, with isolated Authenticode signing (`signtool` PFX or Azure Trusted Signing `WINDOWS_SIGN_DLIB`) in `release-sign`.
- **Delta patches & signed manifests**: `rnpatch-v1` deltas (`fast-diff`, `< 75%` full archive cutoff, `to_sha256` verified) and Ed25519-signed `latest.json` (`schema: 1`, `rune-update-sign`) plus `SHA256SUMS.txt` and GitHub Actions OIDC publish to `services/update` (`POST /api/publish`) in the `release-publish` GitHub Environment.
- **AUR (optional)**: `.github/workflows/publish-aur.yml` updates `radar-desktop-bin` (`PKGBUILD` + `.SRCINFO`) on stable tags when `AUR_SSH_PRIVATE_KEY`, `AUR_USERNAME`, and `AUR_EMAIL` are configured in the `aur` GitHub Environment.

## Offline server backup restore

Radar avoids in-app live SQLite restore so restores never race open WAL connections. Exported settings JSON files and SQLite backups are local and unencrypted.

To restore a backup created with `POST /backup/export` or **Export server backup** in **Settings > Storage**:

1. Stop the server:

```sh
sudo systemctl stop radar-server.service
```

2. Replace the database and delete stale WAL sidecars:

```sh
sudo cp /path/to/radar-server-backup.db /var/lib/radar/server.db
sudo rm -f /var/lib/radar/server.db-wal /var/lib/radar/server.db-shm
```

3. Match ownership and permissions to the service user:

```sh
sudo chown radar:radar /var/lib/radar/server.db
sudo chmod 640 /var/lib/radar/server.db
```

4. Start the server (it re-enables WAL mode on startup):

```sh
sudo systemctl start radar-server.service
sudo systemctl status radar-server.service
```

## Out of scope

- Unattended auto-apply (manual submission is always required).
- Playwright, Puppeteer, and embedded Chromium.
- Automatic discovery re-polling of already-scraped listings (tracking and manual refresh are opt-in).
- Marketplaces beyond Mostaql, Khamsat, Nafezly, and Kafiil.
- Public internet exposure, custom domains, or reverse proxies.
- Arabic RTL UI localization.

Do not send confidential client data in Gemini Free Tier prompts.

## Documentation

- [docs/specification.md](docs/specification.md): current architecture, dependencies, Cargo features, SQLite schemas, HTTP and SSE routes, desktop views, and test commands.
- [CHANGELOG.md](CHANGELOG.md): release history and unreleased cleanup changes.
- [fixtures/README.md](fixtures/README.md): fixture inventory, provenance, and live probe results.
