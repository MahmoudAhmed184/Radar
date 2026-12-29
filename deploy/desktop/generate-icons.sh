#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
APP_ID="dev.radar.desktop"
SVG="$SCRIPT_DIR/hicolor/scalable/apps/${APP_ID}.svg"
SIZES=(16 22 24 32 48 64 128 256 512)
ICO_OUT="$SCRIPT_DIR/${APP_ID}.ico"
ICNS_OUT="$SCRIPT_DIR/${APP_ID}.icns"

if ! command -v rsvg-convert >/dev/null 2>&1; then
    echo "ERROR: rsvg-convert is required to generate PNG icons" >&2
    exit 1
fi

if ! command -v python3 >/dev/null 2>&1; then
    echo "ERROR: python3 is required to package .ico and .icns icons" >&2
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

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT
rsvg-convert -w 1024 -h 1024 --format=png --output="${tmp_dir}/1024.png" "$SVG"

python3 - "$SCRIPT_DIR" "$APP_ID" "$ICO_OUT" "$ICNS_OUT" "${tmp_dir}/1024.png" <<'PY'
import struct
import sys
from pathlib import Path

script_dir = Path(sys.argv[1])
app_id = sys.argv[2]
ico_out = Path(sys.argv[3])
icns_out = Path(sys.argv[4])
png_1024_path = Path(sys.argv[5])

PNG_SIG = b"\x89PNG\r\n\x1a\n"


def read_png(size: int) -> bytes:
    path = png_1024_path if size == 1024 else script_dir / "hicolor" / f"{size}x{size}" / "apps" / f"{app_id}.png"
    data = path.read_bytes()
    if len(data) < 24 or data[:8] != PNG_SIG or data[12:16] != b"IHDR":
        raise SystemExit(f"ERROR: invalid PNG source for {size}x{size}: {path}")
    w, h = struct.unpack(">II", data[16:24])
    if (w, h) != (size, size):
        raise SystemExit(f"ERROR: PNG dimension mismatch for {path}: got {w}x{h}, expected {size}x{size}")
    return data


# 1. Windows multi-resolution ICO (PNG-in-ICO container, Vista+ & Win32 RT_ICON compatible).
ico_sizes = (16, 24, 32, 48, 64, 128, 256)
ico_images = [(size, read_png(size)) for size in ico_sizes]
ico_header = struct.pack("<HHH", 0, 1, len(ico_images))
offset = 6 + 16 * len(ico_images)
ico_entries = bytearray()
ico_payload = bytearray()
for size, png_data in ico_images:
    dim = 0 if size >= 256 else size
    ico_entries.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png_data), offset))
    ico_payload.extend(png_data)
    offset += len(png_data)
ico_out.write_bytes(ico_header + bytes(ico_entries) + bytes(ico_payload))

# 2. macOS multi-resolution ICNS (PNG-based OSType chunks for standard & Retina scales).
icns_chunks = (
    (b"icp4", 16),   # 16x16
    (b"ic11", 32),   # 16x16@2x
    (b"icp5", 32),   # 32x32
    (b"ic12", 64),   # 32x32@2x
    (b"icp6", 64),   # 64x64
    (b"ic07", 128),  # 128x128
    (b"ic13", 256),  # 128x128@2x
    (b"ic08", 256),  # 256x256
    (b"ic14", 512),  # 256x256@2x
    (b"ic09", 512),  # 512x512
    (b"ic10", 1024), # 512x512@2x
)
icns_body = bytearray()
for chunk_type, size in icns_chunks:
    png_data = read_png(size)
    icns_body.extend(chunk_type)
    icns_body.extend(struct.pack(">I", 8 + len(png_data)))
    icns_body.extend(png_data)
icns_total = 8 + len(icns_body)
icns_out.write_bytes(b"icns" + struct.pack(">I", icns_total) + bytes(icns_body))
PY

echo "Generated ${#SIZES[@]} PNG icon sizes, $(basename "$ICO_OUT"), and $(basename "$ICNS_OUT") for ${APP_ID}"
