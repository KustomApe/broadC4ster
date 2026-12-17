#!/usr/bin/env bash
# Builds BroadC4ster.app (release) into build/, or into the directory given with --out.
#
#   scripts/bundle.sh                     # ad-hoc signed build/BroadC4ster.app
#   IDENTITY="Developer ID Application: …" scripts/bundle.sh   # signed with hardened runtime
#   scripts/bundle.sh --out dist          # another directory
#
# The Swift app's scripts/build-app.sh also writes build/BroadC4ster.app: the last one run wins.
set -euo pipefail
cd "$(dirname "$0")/.."

OUT=build
while [ $# -gt 0 ]; do
    case "$1" in
        --out) OUT="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)}"
BUILD="${BUILD:-$(git rev-list --count HEAD 2>/dev/null || echo 1)}"
IDENTITY="${IDENTITY:--}"

cargo build --release --locked

APP="$OUT/BroadC4ster.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/broadc4ster "$APP/Contents/MacOS/broadc4ster"
sed -e "s/@version@/$VERSION/g" -e "s/@build@/$BUILD/g" packaging/Info.plist > "$APP/Contents/Info.plist"
cp packaging/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"

if [ "$IDENTITY" = "-" ]; then
    codesign --force --sign - "$APP"
else
    codesign --force --options runtime --timestamp --sign "$IDENTITY" "$APP"
fi
codesign --verify --strict "$APP"
echo "Built $APP ($VERSION, build $BUILD)"
