#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
APP_ID="dev.radar.desktop"
SVG="$SCRIPT_DIR/hicolor/scalable/apps/${APP_ID}.svg"
SIZES=(16 22 24 32 48 64 128 256 512)

if ! command -v rsvg-convert >/dev/null 2>&1; then
    echo "ERROR: rsvg-convert is required to generate PNG icons" >&2
    exit 1
fi

if [[ ! -f "$SVG" ]]; then
    echo "ERROR: source SVG not found: $SVG" >&2
    exit 1
fi

for size in "${SIZES[@]}"; do
    out_dir="$SCRIPT_DIR/hicolor/${size}x${size}/apps"
    mkdir -p "$out_dir"
    rsvg-convert -w "$size" -h "$size" --format=png --output="${out_dir}/${APP_ID}.png" "$SVG"
done

echo "Generated ${#SIZES[@]} PNG icon sizes for ${APP_ID}"
