#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-12.3}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CONFIG="${1:-debug}"

case "$CONFIG" in
    debug)
        cargo build --manifest-path "$ROOT/Cargo.toml" -p legend-desktop
        BINARY="$ROOT/target/debug/legend-desktop"
        ;;
    release)
        cargo build --manifest-path "$ROOT/Cargo.toml" -p legend-desktop --release
        BINARY="$ROOT/target/release/legend-desktop"
        ;;
    *)
        echo "usage: $0 [debug|release]" >&2
        exit 2
        ;;
esac

APP="$ROOT/dist/Legend.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$BINARY" "$APP/Contents/MacOS/legend-desktop"
cp "$ROOT/packaging/macos/Info.plist" "$APP/Contents/Info.plist"
cp "$ROOT/Resources/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"

# A real Developer ID identity keeps the Screen Recording grant stable across
# rebuilds. Without one, fall back to ad-hoc signing; macOS then treats each
# rebuild as a new app, and the in-app Repair action clears the stale record.
IDENTITY="${LEGEND_SIGN_IDENTITY:--}"
codesign --force --deep --sign "$IDENTITY" "$APP" >/dev/null 2>&1 || true

echo "Built $APP"
if [ "$IDENTITY" = "-" ]; then
    echo "Signed ad-hoc. If Screen Recording stays off after a rebuild, use Repair in the app."
fi
echo "Open it with: open \"$APP\""