#!/bin/sh
# Downloads OpenTUI's prebuilt native library into vendor/opentui-native.
# The `opentui` crate links it but does not build it; the version must match
# the crate's (see crates/outis-tui/Cargo.toml). Idempotent.
set -eu

VERSION="${OPENTUI_VERSION:-0.9.13}"
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) PLATFORM=linux-x64 ;;
  Linux-aarch64) PLATFORM=linux-arm64 ;;
  Darwin-arm64) PLATFORM=darwin-arm64 ;;
  Darwin-x86_64) PLATFORM=darwin-x64 ;;
  *) echo "unsupported platform: $(uname -s)-$(uname -m)" >&2; exit 1 ;;
esac

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/vendor/opentui-native"
STAMP="$DEST/.version"
ARCHIVE="opentui-native-v$VERSION-$PLATFORM.zip"

if [ -f "$STAMP" ] && [ "$(cat "$STAMP")" = "$VERSION-$PLATFORM" ]; then
  echo "opentui-native $VERSION ($PLATFORM) already in $DEST"
  exit 0
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
URL="https://github.com/anomalyco/opentui/releases/download/v$VERSION/$ARCHIVE"
if command -v gh >/dev/null 2>&1; then
  gh release download "v$VERSION" -R anomalyco/opentui -p "$ARCHIVE" -D "$TMP"
else
  curl -fsSL -o "$TMP/$ARCHIVE" "$URL"
fi

rm -rf "$DEST"
mkdir -p "$DEST"
unzip -q "$TMP/$ARCHIVE" -d "$DEST"
printf '%s' "$VERSION-$PLATFORM" > "$STAMP"
echo "opentui-native $VERSION ($PLATFORM) -> $DEST"
