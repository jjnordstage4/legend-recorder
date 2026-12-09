#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CARGO="$ROOT/Cargo.toml"
PLIST="$ROOT/packaging/macos/Info.plist"
LOCK="$ROOT/Cargo.lock"
README="$ROOT/README.md"

usage() {
    cat >&2 <<'USAGE'
usage: scripts/bump-version.sh [patch|minor|major|X.Y.Z]

  patch   bump the patch number (default); 0.1.99 rolls to 0.2.0
  minor   bump the minor number and reset the patch
  major   bump the major number and reset minor and patch
  X.Y.Z   set an explicit version; the patch must be between 0 and 99

The workspace manifest, macOS Info.plist, Cargo.lock, and README artifact
names are updated together.
USAGE
    exit 2
}

current="$(awk '
    /^\[workspace\.package\]/ { in_package = 1; next }
    in_package && /^version[[:space:]]*=/ {
        gsub(/[",]/, "", $3)
        print $3
        exit
    }
' "$CARGO")"
if [[ ! "$current" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]]; then
    echo "error: could not read the workspace version from $CARGO" >&2
    exit 1
fi
major="${BASH_REMATCH[1]}"
minor="${BASH_REMATCH[2]}"
patch="${BASH_REMATCH[3]}"

case "${1:-patch}" in
    patch)
        if (( patch >= 99 )); then
            minor=$((minor + 1))
            patch=0
        else
            patch=$((patch + 1))
        fi
        ;;
    minor)
        minor=$((minor + 1))
        patch=0
        ;;
    major)
        major=$((major + 1))
        minor=0
        patch=0
        ;;
    [0-9]*.[0-9]*.[0-9]*)
        IFS=. read -r major minor patch <<<"$1"
        if [[ ! "$major" =~ ^[0-9]+$ || ! "$minor" =~ ^[0-9]+$ || ! "$patch" =~ ^[0-9]+$ ]]; then
            usage
        fi
        ;;
    *)
        usage
        ;;
esac

if (( patch > 99 )); then
    echo "error: the patch number must be between 0 and 99; 0.1.99 rolls to 0.2.0" >&2
    exit 1
fi

new="$major.$minor.$patch"
if [[ "$new" == "$current" ]]; then
    echo "Version is already $new"
    exit 0
fi

# CFBundleVersion must increase monotonically. Encode major/minor/patch so a
# bump in any position is visible to macOS.
build=$((major * 10000 + minor * 100 + patch))

NEW_VERSION="$new" perl -0pi -e '
    s/(\[workspace\.package\](?:(?!\[).)*?version = ")[^"]+(")/$1$ENV{NEW_VERSION}$2/s
' "$CARGO"

if [[ -x /usr/libexec/PlistBuddy ]]; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $new" "$PLIST"
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $build" "$PLIST"
else
    NEW_VERSION="$new" BUILD_VERSION="$build" perl -0pi -e '
        s/(<key>CFBundleShortVersionString<\/key>\s*<string>)[^<]+(<\/string>)/$1$ENV{NEW_VERSION}$2/;
        s/(<key>CFBundleVersion<\/key>\s*<string>)[^<]+(<\/string>)/$1$ENV{BUILD_VERSION}$2/;
    ' "$PLIST"
fi

if [[ -f "$LOCK" ]]; then
    NEW_VERSION="$new" perl -0pi -e '
        s/(name = "legend-[a-z0-9-]+"\nversion = ")[^"]+(")/$1$ENV{NEW_VERSION}$2/g
    ' "$LOCK"
fi

NEW_VERSION="$new" MAJOR_MINOR="$major.$minor" perl -0pi -e '
    s/Legend-Recorder-\d+\.\d+\.\d+/Legend-Recorder-$ENV{NEW_VERSION}/g;
    s/(Version )\d+\.\d+/$1$ENV{MAJOR_MINOR}/g;
' "$README"

echo "Bumped $current -> $new (CFBundleVersion $build)"
echo "Regenerate packaging/dmg/background.png with scripts/make-brand-assets.sh if the DMG background shows a version."
echo "Update the release notes, commit, then tag v$new."
