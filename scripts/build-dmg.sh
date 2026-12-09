#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST="$ROOT/dist"
APP_NAME="Legend Recorder"
VOL_NAME="Legend Recorder"
VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$ROOT/packaging/macos/Info.plist")"
DMG="$DIST/Legend-Recorder-$VERSION.dmg"
RW="$DIST/.Legend-Recorder-$VERSION-rw.dmg"
STAGE="$DIST/.dmg-stage"
MOUNT="$DIST/.dmg-mount"
MOUNT_DISK="$(basename "$MOUNT")"
APP="$DIST/Legend.app"
SKIP_BUILD=0
INSPECT=0

for arg in "$@"; do
    case "$arg" in
        --skip-build) SKIP_BUILD=1 ;;
        --inspect) INSPECT=1 ;;
        -h|--help)
            echo "usage: $0 [--skip-build] [--inspect]"
            echo
            echo "  --skip-build  Package the existing dist/Legend.app"
            echo "  --inspect     Leave the writable image mounted for visual review"
            exit 0
            ;;
        *)
            echo "unknown option: $arg" >&2
            exit 2
            ;;
    esac
done

if [[ "$INSPECT" == "1" && -d "$MOUNT" ]]; then
    echo "error: $MOUNT already exists; detach the previous image first" >&2
    exit 1
fi

cleanup() {
    if [[ "$INSPECT" == "1" ]]; then
        return
    fi
    if [[ -d "$MOUNT" ]]; then
        hdiutil detach "$MOUNT" -force >/dev/null 2>&1 || true
        rmdir "$MOUNT" >/dev/null 2>&1 || true
    fi
    rm -rf "$STAGE" "$RW"
}
trap cleanup EXIT

for asset in \
    "$ROOT/Resources/AppIcon.icns" \
    "$ROOT/Resources/AppIcon-1024.png" \
    "$ROOT/packaging/dmg/background.png" \
    "$ROOT/packaging/dmg/background@2x.png"; do
    if [[ ! -f "$asset" ]]; then
        echo "error: missing brand asset: $asset" >&2
        echo "Run scripts/make-brand-assets.sh first." >&2
        exit 1
    fi
done

if [[ "$SKIP_BUILD" == "0" ]]; then
    echo "Building release app..."
    "$ROOT/scripts/build-app.sh" release
fi

if [[ ! -d "$APP" ]]; then
    echo "error: app bundle not found at $APP" >&2
    exit 1
fi

if ! codesign --verify --deep --strict "$APP"; then
    echo "error: $APP has an invalid signature; run scripts/build-app.sh release first" >&2
    exit 1
fi

echo "Staging installer..."
rm -rf "$STAGE" "$MOUNT" "$RW" "$DMG"
mkdir -p "$STAGE/.background"

ditto "$APP" "$STAGE/$APP_NAME.app"
ln -s /Applications "$STAGE/Applications"
cp "$ROOT/packaging/dmg/background.png" "$STAGE/.background/background.png"
cp "$ROOT/packaging/dmg/background@2x.png" "$STAGE/.background/background@2x.png"
cp "$ROOT/Resources/AppIcon.icns" "$STAGE/.VolumeIcon.icns"

# Preserve the signature produced by build-app.sh. Never re-sign the staged
# copy ad hoc here: that silently downgrades a Developer ID build and changes
# the Screen Recording identity of the app users install.
if ! codesign --verify --deep --strict "$STAGE/$APP_NAME.app"; then
    echo "error: the staged app lost its signature; rebuild the app before packaging" >&2
    exit 1
fi
xattr -cr "$STAGE/$APP_NAME.app" 2>/dev/null || true
if ! codesign --verify --deep --strict "$STAGE/$APP_NAME.app"; then
    echo "error: the staged app signature became invalid after metadata cleanup" >&2
    exit 1
fi
chflags hidden "$STAGE/.background" "$STAGE/.VolumeIcon.icns" 2>/dev/null || true

SIZE_KB="$(du -sk "$STAGE" | awk '{print $1}')"
SIZE_KB=$((SIZE_KB + 16000))

echo "Creating writable disk image..."
hdiutil create \
    -volname "$VOL_NAME" \
    -srcfolder "$STAGE" \
    -fs HFS+ \
    -format UDRW \
    -size "${SIZE_KB}k" \
    "$RW" >/dev/null

mkdir -p "$MOUNT"
hdiutil attach "$RW" \
    -readwrite \
    -noverify \
    -noautoopen \
    -mountpoint "$MOUNT" >/dev/null

if [[ -f "$MOUNT/.VolumeIcon.icns" ]]; then
    SetFile -a C "$MOUNT" 2>/dev/null || true
fi

CLOSE_FINDER_WINDOW="close container window"
if [[ "$INSPECT" == "1" ]]; then
    CLOSE_FINDER_WINDOW="-- keep window open for inspection"
fi

echo "Applying Finder layout..."
osascript <<APPLESCRIPT
with timeout of 90 seconds
    tell application "Finder"
        tell disk "$MOUNT_DISK"
            open
            set current view of container window to icon view
            set toolbar visible of container window to false
            set statusbar visible of container window to false
            set pathbar visible of container window to false
            set the bounds of container window to {160, 110, 960, 618}
            set viewOptions to the icon view options of container window
            set arrangement of viewOptions to not arranged
            set icon size of viewOptions to 136
            set text size of viewOptions to 12
            set background picture of viewOptions to file ".background:background.png" of container window
            set position of item "$APP_NAME.app" of container window to {200, 274}
            set position of item "Applications" of container window to {600, 274}
            update without registering applications
            delay 2
            $CLOSE_FINDER_WINDOW
        end tell
    end tell
end timeout
APPLESCRIPT

sync
sleep 1

if [[ ! -s "$MOUNT/.DS_Store" ]]; then
    echo "error: Finder did not save the window layout (.DS_Store missing)" >&2
    exit 1
fi

# Finder can consume the root volume icon while applying the window layout.
# Reassert it after the window has closed so it survives conversion.
cp "$ROOT/Resources/AppIcon.icns" "$MOUNT/.VolumeIcon.icns"
chflags hidden "$MOUNT/.VolumeIcon.icns" 2>/dev/null || true
SetFile -a C "$MOUNT" 2>/dev/null || true
sync

if [[ "$INSPECT" == "1" ]]; then
    echo
    echo "Inspect mode: $VOL_NAME is mounted at $MOUNT"
    echo "Writable image: $RW"
    echo "Detach with: hdiutil detach \"$MOUNT\""
    exit 0
fi

echo "Ejecting..."
hdiutil detach "$MOUNT" >/dev/null
rmdir "$MOUNT" 2>/dev/null || true

echo "Compressing..."
hdiutil convert "$RW" -format UDZO -imagekey zlib-level=9 -ov -o "$DMG" >/dev/null

if command -v osascript >/dev/null && [[ -f "$ROOT/scripts/set-dmg-icon.applescript" ]]; then
    if ! osascript "$ROOT/scripts/set-dmg-icon.applescript" \
        "$ROOT/Resources/AppIcon-1024.png" "$DMG" >/dev/null; then
        echo "warning: could not set the cosmetic DMG file icon" >&2
    fi
fi

echo "Verifying..."
hdiutil verify "$DMG" >/dev/null

CHECKSUM="$(shasum -a 256 "$DMG" | awk '{print $1}')"
printf '%s  %s\n' "$CHECKSUM" "$(basename "$DMG")" > "$DMG.sha256"

echo
echo "Built $DMG"
echo "SHA-256 $CHECKSUM"
echo "Size    $(du -h "$DMG" | awk '{print $1}')"