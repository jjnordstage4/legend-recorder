#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-12.3}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# Release is the default so the assembled app runs with LTO and no debug
# assertions. Pass `debug` explicitly for faster iteration.
CONFIG="${1:-release}"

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
        echo "usage: $0 [release|debug] (default: release)" >&2
        exit 2
        ;;
esac

APP="$ROOT/dist/Legend.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$BINARY" "$APP/Contents/MacOS/legend-desktop"
cp "$ROOT/packaging/macos/Info.plist" "$APP/Contents/Info.plist"
cp "$ROOT/Resources/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"

# Keep the licenses and notices with the distributed app, not just in git.
mkdir -p "$APP/Contents/Resources/Licenses"
cp -R "$ROOT/LICENSES/." "$APP/Contents/Resources/Licenses/"
cp "$ROOT/LICENSE-MIT" "$ROOT/LICENSE-APACHE" "$ROOT/LICENSING.md" \
    "$ROOT/THIRD_PARTY_NOTICES.md" "$ROOT/PRIVACY.md" \
    "$APP/Contents/Resources/Licenses/"

plutil -lint "$APP/Contents/Info.plist" >/dev/null
VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP/Contents/Info.plist")"
if [[ -z "$VERSION" ]]; then
    echo "error: Info.plist has no CFBundleShortVersionString" >&2
    exit 1
fi

# A real Developer ID identity keeps the Screen Recording grant stable across
# rebuilds. Without one, fall back to ad-hoc signing; macOS then treats each
# rebuild as a new app, and the in-app Repair action clears the stale record.
# Signing is required: a silently unsigned bundle cannot be trusted in the DMG.
IDENTITY="${LEGEND_SIGN_IDENTITY:--}"
echo "Signing with identity: $IDENTITY"
if ! codesign --force --deep --sign "$IDENTITY" "$APP"; then
    echo "error: codesign failed for $APP (identity: $IDENTITY)" >&2
    exit 1
fi
if ! codesign --verify --deep --strict "$APP"; then
    echo "error: signature verification failed for $APP" >&2
    exit 1
fi

echo "Built $APP ($VERSION)"
if [ "$IDENTITY" = "-" ]; then
    echo "Signed ad-hoc, not notarized. If Screen Recording stays off after a rebuild, use Repair in the app."
else
    echo "Signed with Developer ID. Notarization is a separate release step and is not performed by this script."
fi
echo "Open it with: open \"$APP\""