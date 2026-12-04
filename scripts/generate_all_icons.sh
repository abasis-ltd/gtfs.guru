#!/usr/bin/env bash
# Regenerate the desktop app icon set from the GTFS Guru logo mark.
#
# Sources, all vector:
#   website/favicon.svg                 the mark on a full-bleed tile
#   icon-src/manifest.json              `cargo tauri icon` manifest
#   icon-src/android-foreground.svg     the mark alone, for adaptive icons
#   icon-src/macos.svg                  the tile inset on the macOS icon grid
# (icon-src/ is under crates/gtfs_validator_gui/.)
#
# Needs tauri-cli with manifest support (tested with 2.10).

set -euo pipefail

cd "$(dirname "$0")/../crates/gtfs_validator_gui"

# Windows, Linux, iOS and Android take the full-bleed tile.
cargo tauri icon icon-src/manifest.json --output icons

# macOS draws icons as given, so its tile carries its own transparent margin
# and corner shape. Generate that set aside and keep only the .icns.
MACOS_DIR="$(mktemp -d "${TMPDIR:-/tmp}/gtfs-guru-macos-icon.XXXXXX")"
trap 'rm -rf "$MACOS_DIR"' EXIT
cargo tauri icon icon-src/macos.svg --output "$MACOS_DIR"
cp "$MACOS_DIR/icon.icns" icons/icon.icns

echo "Icons regenerated in crates/gtfs_validator_gui/icons."
