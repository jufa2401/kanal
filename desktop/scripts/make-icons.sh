#!/opt/homebrew/bin/bash
# Redraws the committed app icons in desktop/icons/ from scripts/make-icon.swift (macOS only: it draws with AppKit):
#   AppIcon.icns       the macOS bundle's icon (cargo-packager copies an .icns as is)
#   <N>x<N>.png        16-512 px for Linux (.deb and AppImage: /usr/share/icons/hicolor/<N>x<N>/apps/kanal.png)
# Run it after changing the drawing, and commit the result.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
icons="$(cd "$script_dir/.." && pwd)/icons"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

swift "$script_dir/make-icon.swift" "$work/AppIcon.iconset"
mkdir -p "$icons"
rm -f "$icons"/*.png "$icons/AppIcon.icns"
iconutil -c icns "$work/AppIcon.iconset" -o "$icons/AppIcon.icns"
# Each size drawn at that size (64 px is the iconset's 32 pt @2x)
for n in 16 32 128 256 512; do
    cp "$work/AppIcon.iconset/icon_${n}x${n}.png" "$icons/${n}x${n}.png"
done
cp "$work/AppIcon.iconset/icon_32x32@2x.png" "$icons/64x64.png"
ls -l "$icons"
