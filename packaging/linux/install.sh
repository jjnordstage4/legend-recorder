#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
BIN_DIR="$PREFIX/bin"
APPLICATIONS_DIR="$PREFIX/share/applications"
ICON_DIR="$PREFIX/share/icons/hicolor/1024x1024/apps"
DOC_DIR="$PREFIX/share/doc/legend-recorder"

mkdir -p "$BIN_DIR" "$APPLICATIONS_DIR" "$ICON_DIR" "$DOC_DIR"

install -m 755 "$ROOT/bin/legend-recorder" "$BIN_DIR/legend-recorder"
install -m 755 "$ROOT/bin/legend-cli" "$BIN_DIR/legend-cli"
install -m 644 "$ROOT/share/applications/legend-recorder.desktop" \
    "$APPLICATIONS_DIR/legend-recorder.desktop"
install -m 644 "$ROOT/share/icons/hicolor/1024x1024/apps/legend-recorder.png" \
    "$ICON_DIR/legend-recorder.png"
install -m 644 "$ROOT/README.md" "$DOC_DIR/README.md"

update-desktop-database "$APPLICATIONS_DIR" >/dev/null 2>&1 || true

echo "Installed Legend Recorder to $PREFIX"
echo "Launch it from your application menu, or run: legend-recorder"
if ! printf '%s' ":$PATH:" | grep -q ":$BIN_DIR:"; then
    echo "Note: $BIN_DIR is not on PATH. Add it to use the legend-cli command."
fi