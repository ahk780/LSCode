#!/usr/bin/env bash
# Builds a macOS `LS Code.app` bundle (zipped) wrapping the native macOS `lscode` binary.
# Double-clicking `LS Code.app` launches `lscode app` (native WKWebView desktop window) with no Terminal window.
#
# Usage:
#   packaging/macos/build-app.sh <path-to-lscode-macos-binary> <output.zip>
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "Usage: $0 <binary> <output.zip>" >&2
  exit 1
fi

BIN="$1"
OUT="$2"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

if [ ! -f "$BIN" ]; then
  echo "Binary not found: $BIN" >&2
  exit 1
fi

VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -n 1)"
if [ -z "$VERSION" ]; then
  echo "Could not read version from $REPO_ROOT/Cargo.toml" >&2
  exit 1
fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

APP="$STAGE/LS Code.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

install -m 0755 "$BIN" "$APP/Contents/MacOS/lscode"

cat > "$APP/Contents/MacOS/LS Code" <<'EOF'
#!/bin/sh
HERE="$(cd "$(dirname "$0")" && pwd)"
if [ -d "${HOME:-}" ] && [ "$(pwd)" = "/" ]; then
  cd "$HOME" || true
fi
exec "$HERE/lscode" app "$@"
EOF
chmod 0755 "$APP/Contents/MacOS/LS Code"

ICON_SRC="$REPO_ROOT/packaging/brand/app-icon-1024x1024.png"
if [ -f "$ICON_SRC" ] && command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
  ICONSET="$STAGE/AppIcon.iconset"
  mkdir -p "$ICONSET"
  for sz in 16 32 128 256 512; do
    sips -z "$sz" "$sz" "$ICON_SRC" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
    sz2=$((sz * 2))
    sips -z "$sz2" "$sz2" "$ICON_SRC" --out "$ICONSET/icon_${sz}x${sz}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"
fi

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>LS Code</string>
  <key>CFBundleExecutable</key>
  <string>LS Code</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>com.lessstrict.lscode</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>LS Code</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>$VERSION</string>
  <key>CFBundleVersion</key>
  <string>$VERSION</string>
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>LS Code uses the microphone when you start a live LS Voice conversation.</string>
</dict>
</plist>
EOF

mkdir -p "$(dirname "$OUT")"
rm -f "$OUT"
if command -v ditto >/dev/null 2>&1; then
  ditto -c -k --sequesterRsrc --keepParent "$APP" "$OUT"
else
  (cd "$STAGE" && zip -qr "$(cd "$(dirname "$OUT")" && pwd)/$(basename "$OUT")" "LS Code.app")
fi
echo "Built $OUT (LS Code.app $VERSION)"
