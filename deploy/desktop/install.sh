#!/usr/bin/env bash
set -euo pipefail

APP_ID="dev.radar.desktop"
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
SIZES=(16 22 24 32 48 64 128 256 512)

DATA_HOME="${XDG_DATA_HOME:-${HOME}/.local/share}"
CONFIG_HOME="${XDG_CONFIG_HOME:-${HOME}/.config}"
DEFAULT_BIN_PATH="${HOME}/.local/bin/radar-desktop"
BIN_PATH="$DEFAULT_BIN_PATH"
CUSTOM_BIN=false
UNINSTALL=false

usage() {
    cat <<'EOF'
Usage: install.sh [OPTIONS]

Install or uninstall Radar desktop integration (desktop entry, hicolor icons,
and optional binary/systemd user unit) for the current user.

Options:
  --bin-path PATH   Install/reference the radar-desktop binary at PATH
                    (default: ~/.local/bin/radar-desktop)
  --uninstall       Remove dev.radar.desktop.desktop and hicolor icon files
                    while preserving data, config, binary, and systemd unit
  -h, --help        Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --bin-path)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "ERROR: --bin-path requires a non-empty path" >&2
                exit 1
            fi
            BIN_PATH="$2"
            CUSTOM_BIN=true
            shift 2
            ;;
        --bin-path=*)
            BIN_PATH="${1#--bin-path=}"
            if [[ -z "$BIN_PATH" ]]; then
                echo "ERROR: --bin-path requires a non-empty path" >&2
                exit 1
            fi
            CUSTOM_BIN=true
            shift
            ;;
        --uninstall)
            UNINSTALL=true
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        --)
            shift
            break
            ;;
        *)
            echo "ERROR: unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [[ $# -gt 0 ]]; then
    echo "ERROR: unexpected argument: $1" >&2
    usage >&2
    exit 1
fi

APPS_DIR="${DATA_HOME}/applications"
HICOLOR_DEST="${DATA_HOME}/icons/hicolor"
SYSTEMD_USER_DIR="${CONFIG_HOME}/systemd/user"
DESKTOP_DEST="${APPS_DIR}/${APP_ID}.desktop"
SERVICE_DEST="${SYSTEMD_USER_DIR}/radar-desktop.service"

resolve_abs_path() {
    local p="$1"
    local dir base
    if [[ "$p" == */* ]]; then
        dir="${p%/*}"
        base="${p##*/}"
        [[ -z "$dir" ]] && dir="/"
    else
        dir="."
        base="$p"
    fi
    if [[ -d "$dir" ]]; then
        printf '%s/%s\n' "$(cd -- "$dir" && pwd -P)" "$base"
    elif [[ "$p" == /* ]]; then
        printf '%s\n' "$p"
    else
        printf '%s/%s\n' "$(pwd -P)" "$p"
    fi
}

# Quote and escape a single argument for the Desktop Entry Spec `Exec=` key.
# Note that Desktop Entry string values unescape `\\` before Exec argument parsing,
# and `%` introduces field codes unless doubled to `%%`.
escape_desktop_exec_arg() {
    local s="$1"
    # Always double field-code marker `%`.
    s="${s//%/%%}"
    # Check for characters that require quoting per Desktop Entry Spec.
    local needs_quote=false
    local i ch
    for (( i = 0; i < ${#s}; i++ )); do
        ch="${s:i:1}"
        case "$ch" in
            ' '|$'\t'|$'\n'|$'\r'|'"'|"'"|'`'|'\'|'>'|'<'|'~'|'|'|'&'|';'|'$'|'*'|'?'|'#'|'('|')')
                needs_quote=true
                break
                ;;
        esac
    done
    if [[ "$needs_quote" == true ]]; then
        # Inside double quotes: escape `\`, `"`, `` ` ``, `$` for Exec quoting,
        # then escape `\` once more for Desktop Entry string-value unescaping.
        local out=""
        local i ch
        for (( i = 0; i < ${#s}; i++ )); do
            ch="${s:i:1}"
            case "$ch" in
                \\) out+='\\\\' ;;
                '"') out+='\\"' ;;
                '`') out+='\\`' ;;
                '$') out+='\\$' ;;
                $'\n') out+='\\n' ;;
                $'\t') out+='\\t' ;;
                $'\r') out+='\\r' ;;
                *) out+="$ch" ;;
            esac
        done
        printf '"%s"' "$out"
    else
        printf '%s' "$s"
    fi
}

# Quote and escape an executable path for a systemd `ExecStart=` directive.
escape_systemd_exec_arg() {
    local s="$1"
    s="${s//%/%%}"
    s="${s//\$/\$\$}"
    local out=""
    local i ch
    local needs_quote=false
    for (( i = 0; i < ${#s}; i++ )); do
        ch="${s:i:1}"
        case "$ch" in
            ' '|$'\t'|'"'|"'"|'\')
                needs_quote=true
                break
                ;;
        esac
    done
    if [[ "$needs_quote" == true ]]; then
        for (( i = 0; i < ${#s}; i++ )); do
            ch="${s:i:1}"
            case "$ch" in
                \\) out+='\\' ;;
                '"') out+='\"' ;;
                *) out+="$ch" ;;
            esac
        done
        printf '"%s"' "$out"
    else
        printf '%s' "$s"
    fi
}

refresh_caches() {
    if command -v update-desktop-database >/dev/null 2>&1 && [[ -d "$APPS_DIR" ]]; then
        update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -d "$HICOLOR_DEST" ]]; then
        gtk-update-icon-cache -f -t "$HICOLOR_DEST" >/dev/null 2>&1 || true
    fi
    if command -v kbuildsycoca6 >/dev/null 2>&1; then
        kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    fi
}

if [[ "$UNINSTALL" == true ]]; then
    rm -f "$DESKTOP_DEST"
    rm -f "${HICOLOR_DEST}/scalable/apps/${APP_ID}.svg"
    for size in "${SIZES[@]}"; do
        rm -f "${HICOLOR_DEST}/${size}x${size}/apps/${APP_ID}.png"
    done
    refresh_caches
    cat <<EOF
Removed Radar desktop entry and hicolor icons from:
  ${DESKTOP_DEST}
  ${HICOLOR_DEST}/*/apps/${APP_ID}.*

Preserved your database, configuration, binary, and systemd user unit.
To remove the systemd unit and binary manually, run:
  systemctl --user disable --now radar-desktop.service
  rm -f "${SERVICE_DEST}"
  systemctl --user daemon-reload
  rm -f "${BIN_PATH}"
EOF
    exit 0
fi

DESKTOP_SRC="${SCRIPT_DIR}/${APP_ID}.desktop"
HICOLOR_SRC="${SCRIPT_DIR}/hicolor"
BIN_SRC="${SCRIPT_DIR}/radar-desktop"

if [[ -f "${SCRIPT_DIR}/radar-desktop.service" ]]; then
    SERVICE_SRC="${SCRIPT_DIR}/radar-desktop.service"
elif [[ -f "${SCRIPT_DIR}/../systemd/radar-desktop.service" ]]; then
    SERVICE_SRC="${SCRIPT_DIR}/../systemd/radar-desktop.service"
else
    SERVICE_SRC=""
fi

if [[ ! -f "$DESKTOP_SRC" ]]; then
    echo "ERROR: desktop entry not found: $DESKTOP_SRC" >&2
    exit 1
fi
if [[ ! -d "$HICOLOR_SRC" ]]; then
    echo "ERROR: icon directory not found: $HICOLOR_SRC" >&2
    exit 1
fi

ABS_BIN_PATH="$(resolve_abs_path "$BIN_PATH")"
ABS_DEFAULT_BIN_PATH="$(resolve_abs_path "$DEFAULT_BIN_PATH")"
if [[ "$ABS_BIN_PATH" != "$ABS_DEFAULT_BIN_PATH" ]]; then
    CUSTOM_BIN=true
fi

# Copy adjacent binary from an extracted release tarball if present.
if [[ -f "$BIN_SRC" ]]; then
    if [[ ! ( -e "$ABS_BIN_PATH" && "$BIN_SRC" -ef "$ABS_BIN_PATH" ) ]]; then
        install -Dm0755 "$BIN_SRC" "$ABS_BIN_PATH"
        echo "Installed binary: ${ABS_BIN_PATH}"
    fi
fi

# Install hicolor icons (scalable SVG + pre-rendered PNGs).
install -Dm0644 \
    "${HICOLOR_SRC}/scalable/apps/${APP_ID}.svg" \
    "${HICOLOR_DEST}/scalable/apps/${APP_ID}.svg"
for size in "${SIZES[@]}"; do
    install -Dm0644 \
        "${HICOLOR_SRC}/${size}x${size}/apps/${APP_ID}.png" \
        "${HICOLOR_DEST}/${size}x${size}/apps/${APP_ID}.png"
done

# Install desktop entry with Exec= rewritten to the escaped absolute binary path.
escaped_exec="$(escape_desktop_exec_arg "$ABS_BIN_PATH")"
tmp_desktop="$(mktemp)"
trap 'rm -f "$tmp_desktop" "${tmp_service:-}"' EXIT
while IFS= read -r line || [[ -n "$line" ]]; do
    if [[ "$line" == Exec=* ]]; then
        printf 'Exec=%s\n' "$escaped_exec"
    else
        printf '%s\n' "$line"
    fi
done < "$DESKTOP_SRC" > "$tmp_desktop"
install -Dm0644 "$tmp_desktop" "$DESKTOP_DEST"

# Install systemd user unit if present, rewriting ExecStart= when using a custom binary path.
if [[ -n "$SERVICE_SRC" ]]; then
    if [[ "$CUSTOM_BIN" == true ]]; then
        escaped_systemd_bin="$(escape_systemd_exec_arg "$ABS_BIN_PATH")"
        tmp_service="$(mktemp)"
        while IFS= read -r line || [[ -n "$line" ]]; do
            if [[ "$line" == ExecStart=* ]]; then
                val="${line#ExecStart=}"
                # Preserve trailing arguments such as --minimized.
                if [[ "$val" == *" "* ]]; then
                    args="${val#* }"
                    printf 'ExecStart=%s %s\n' "$escaped_systemd_bin" "$args"
                else
                    printf 'ExecStart=%s\n' "$escaped_systemd_bin"
                fi
            else
                printf '%s\n' "$line"
            fi
        done < "$SERVICE_SRC" > "$tmp_service"
        install -Dm0644 "$tmp_service" "$SERVICE_DEST"
    else
        install -Dm0644 "$SERVICE_SRC" "$SERVICE_DEST"
    fi
    echo "Installed systemd user unit: ${SERVICE_DEST}"
fi

refresh_caches

cat <<EOF
Installed Radar desktop integration:
  Desktop entry: ${DESKTOP_DEST}
  Icons:         ${HICOLOR_DEST}/*/apps/${APP_ID}.*
  Exec:          ${escaped_exec}

To enable or reload the systemd user service, run:
  systemctl --user daemon-reload
  systemctl --user enable --now radar-desktop.service
EOF
