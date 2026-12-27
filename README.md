# Radar

Radar monitors freelance job listings on Mostaql, Khamsat (requests), Nafezly, and Kafiil. It splits the work between a headless Rust server over Tailscale and a native desktop client for CachyOS on KDE Plasma.

**Version:** `v0.6.1` (Rust 2024 edition, `rustc 1.100`).

## Workspace layout

- `crates/radar-core`: shared domain models, boundary traits (`HttpTransport`, `Clock`, `NotificationTraySink`), `WreqTransport`, optional `moli` browser fallback, marketplace parsers, filter engine, Cairo schedule helpers, scoring, prefill math, Gemini client, and bridge protocol types.
- `crates/radar-storage`: SQLite WAL stores (`ServerStore` at `PRAGMA user_version = 5`, `DesktopStore` at `PRAGMA user_version = 20`), FTS5 trigram search, analytics, backups, and settings export and import.
- `crates/radar-server`: headless Axum sync, SSE, tracking, refresh, backup, and control server with zero Rune dependencies.
- `crates/radar-desktop`: native KDE Plasma client built on pinned `anomalyco/rune` (`c0c6c65f1516458136389c8c93b66e73a67eea2a`) with `StatusNotifierItem` tray integration, desktop notifications, KWallet secrets, and a loopback WebSocket bridge (`ws://127.0.0.1:8788`).
- `extension/`: WXT Manifest V3 companion extension built with `pnpm` for Chrome and Firefox.
- `deploy/desktop/`: `.desktop` entry, `hicolor` icons, `generate-icons.sh`, and user-level `install.sh`.
- `deploy/systemd/`: `radar-server.service` and `radar-desktop.service` (`--minimized` autostart).
- `.github/workflows/`: CI, server release build (`x86_64-unknown-linux-gnu`), and tagged release packaging.

## Requirements

- Rust `1.100` (pinned in `rust-toolchain.toml`).
- Native build tools for BoringSSL (`cmake`, `clang`, `libclang`, `perl`, `pkg-config`).
- Linux desktop runtime libraries for `radar-desktop` (`vulkan`, `xkbcommon`, `wayland`).
- Node.js `>=20.19.0` and `pnpm@12.30.1` for `extension/`.
- `rsvg-convert` if you regenerate PNG icons from SVG.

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

Verify and build the companion extension:

```sh
cd extension
pnpm install --frozen-lockfile
pnpm run typecheck
pnpm test
pnpm run build
pnpm run build:firefox
```

## Desktop integration (KDE Plasma Wayland)

Install the `.desktop` entry, `hicolor` icons, and `radar-desktop.service` user unit without root:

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

Regenerate PNG icons from `deploy/desktop/hicolor/scalable/apps/dev.radar.desktop.svg`:

```sh
./deploy/desktop/generate-icons.sh
```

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
- Arabic RTL UI localization and non-CachyOS or non-KDE desktop targets.

Do not send confidential client data in Gemini Free Tier prompts.

## Documentation

- [docs/specification.md](docs/specification.md): current architecture, dependencies, Cargo features, SQLite schemas, HTTP and SSE routes, desktop views, and test commands.
- [docs/adr/0001-backlog-reconciliation.md](docs/adr/0001-backlog-reconciliation.md): reconciled architectural decisions and records of superseded or removed choices.
- [CHANGELOG.md](CHANGELOG.md): release history and unreleased cleanup changes.
- [fixtures/README.md](fixtures/README.md): fixture inventory, provenance, and live probe results.
