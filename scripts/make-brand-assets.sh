#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CHROME="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"

if [[ ! -x "$CHROME" ]]; then
    echo "error: Chrome not found at $CHROME" >&2
    echo "Set CHROME=/path/to/Google Chrome and run again." >&2
    exit 1
fi

mkdir -p "$ROOT/Resources" "$ROOT/packaging/dmg"

render() {
    local source="$1"
    local output="$2"
    local width="$3"
    local height="$4"
    local scale="$5"
    local profile
    profile="$(mktemp -d "${TMPDIR:-/tmp}/legend-chrome.XXXXXX")"

    if ! "$CHROME" \
        --headless=new \
        --disable-gpu \
        --no-sandbox \
        --hide-scrollbars \
        --run-all-compositor-stages-before-draw \
        --virtual-time-budget=1500 \
        --user-data-dir="$profile" \
        --no-first-run \
        --no-default-browser-check \
        --force-device-scale-factor="$scale" \
        --window-size="$width,$height" \
        --default-background-color=00000000 \
        --screenshot="$output" \
        "file://$source" >/dev/null 2>&1; then
        rm -rf "$profile"
        return 1
    fi

    rm -rf "$profile"
}

# AppIcon-rounded.png is the transparent, rounded export of the supplied
# raster; its black outer frame has already been removed. Keep the original
# AppIcon-source.png untouched for provenance.
ICON_MASTER="$ROOT/Resources/AppIcon-rounded.png"
if [[ ! -f "$ICON_MASTER" ]]; then
    echo "error: missing rounded icon master: $ICON_MASTER" >&2
    exit 1
fi

echo "Rendering app icon from the rounded master..."
sips -z 1024 1024 "$ICON_MASTER" --out "$ROOT/Resources/AppIcon-1024.png" >/dev/null

ICONSET="$ROOT/Resources/AppIcon.iconset"
rm -rf "$ICONSET"
mkdir -p "$ICONSET"

for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$ROOT/Resources/AppIcon-1024.png" \
        --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" "$ROOT/Resources/AppIcon-1024.png" \
        --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done

iconutil -c icns "$ICONSET" -o "$ROOT/Resources/AppIcon.icns"
rm -rf "$ICONSET"

echo "Rendering DMG background..."
render "$ROOT/packaging/dmg/background.html" "$ROOT/packaging/dmg/background@2x.png" 800 480 2
sips -z 480 800 "$ROOT/packaging/dmg/background@2x.png" \
    --out "$ROOT/packaging/dmg/background.png" >/dev/null

echo "Wrote:"
echo "  Resources/AppIcon.icns"
echo "  Resources/AppIcon-1024.png (from AppIcon-rounded.png)"
echo "  packaging/dmg/background.png"
echo "  packaging/dmg/background@2x.png"