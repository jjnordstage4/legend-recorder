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

# Ad-hoc signing gives macOS a stable identity for the Screen Recording and
# Microphone permission prompts. Developer ID signing/notarization is required
# before distributing this outside the machine that built it.
codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true

echo "Built $APP"
echo "Open it with: open \"$APP\""