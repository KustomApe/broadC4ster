#!/usr/bin/env bash
# Renders packaging/icon.svg into packaging/AppIcon.icns (the app bundle's icon) and
# packaging/icon.png (the README and the window icon). Run it after editing the SVG and commit
# all three, so builds, including the Homebrew formula, don't need an SVG renderer.
#
#   scripts/icon.sh        # needs rsvg-convert: brew install librsvg
set -euo pipefail
cd "$(dirname "$0")/.."

command -v rsvg-convert >/dev/null || { echo "rsvg-convert not found: brew install librsvg" >&2; exit 1; }
SET="$(mktemp -d)/AppIcon.iconset"
mkdir -p "$SET"
trap 'rm -rf "$(dirname "$SET")"' EXIT
for s in 16 32 128 256 512; do
    rsvg-convert -w "$s" -h "$s" packaging/icon.svg -o "$SET/icon_${s}x${s}.png"
    rsvg-convert -w $((s * 2)) -h $((s * 2)) packaging/icon.svg -o "$SET/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$SET" -o packaging/AppIcon.icns
rsvg-convert -w 256 -h 256 packaging/icon.svg -o packaging/icon.png
echo "packaging/AppIcon.icns and packaging/icon.png updated"
