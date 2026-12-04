#!/usr/bin/env bash
# Renders scripts/og-image/og-image.html to website/og-image.jpg (1200x630).
# Needs Google Chrome (or CHROME=/path/to/chrome) and ffmpeg.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
src="$root/scripts/og-image/og-image.html"
out="$root/website/og-image.jpg"
chrome="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Drawn at 2x and scaled down, so the type edges are not left to JPEG alone.
"$chrome" --headless=new --disable-gpu --hide-scrollbars \
    --user-data-dir="$tmp/profile" --allow-file-access-from-files \
    --window-size=1200,630 --force-device-scale-factor=2 \
    --virtual-time-budget=5000 \
    --screenshot="$tmp/og.png" "file://$src" >/dev/null 2>&1

ffmpeg -v error -y -i "$tmp/og.png" -vf "scale=1200:630:flags=lanczos" \
    -q:v 2 -pix_fmt yuvj444p "$out"

echo "wrote $out"
