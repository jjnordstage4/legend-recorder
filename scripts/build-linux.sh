#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

if [[ "$(uname -s)" != "Linux" ]]; then
    echo "build-linux.sh must run on Linux; use the GitHub Actions Linux job." >&2
    exit 2
fi

VERSION="${VERSION:-$(
    awk '/^\[workspace.package\]/{found=1; next} found && /^version =/{gsub(/[",]/,"",$3); print $3; exit}' \
        "$ROOT/Cargo.toml"
)}"
NAME="Legend-Recorder-${VERSION}-linux-x86_64"
STAGE_ROOT="$ROOT/dist/linux"
STAGE="$STAGE_ROOT/$NAME"

rm -rf "$STAGE"
mkdir -p \
    "$STAGE/bin" \
    "$STAGE/share/applications" \
    "$STAGE/share/icons/hicolor/1024x1024/apps"

cargo build --manifest-path "$ROOT/Cargo.toml" --release \
    -p legend-desktop -p legend-cli

install -m 755 "$ROOT/target/release/legend-desktop" "$STAGE/bin/legend-recorder"
install -m 755 "$ROOT/target/release/legend-cli" "$STAGE/bin/legend-cli"
install -m 644 "$ROOT/packaging/linux/legend-recorder.desktop" \
    "$STAGE/share/applications/legend-recorder.desktop"
install -m 644 "$ROOT/Resources/AppIcon-1024.png" \
    "$STAGE/share/icons/hicolor/1024x1024/apps/legend-recorder.png"
install -m 755 "$ROOT/packaging/linux/install.sh" "$STAGE/install.sh"
install -m 644 "$ROOT/packaging/linux/README.md" "$STAGE/README.md"

ARCHIVE="$ROOT/dist/$NAME.tar.gz"
tar -C "$STAGE_ROOT" -czf "$ARCHIVE" "$NAME"
(
    cd "$ROOT/dist"
    sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256"
)

echo "Built $ARCHIVE"
echo "Checksum: $ARCHIVE.sha256"
echo "Install with: tar xzf $(basename "$ARCHIVE") && cd $NAME && ./install.sh"