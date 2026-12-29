#!/usr/bin/env bash
# Builds an Ubuntu / Zorin OS / Debian .deb package for LS Code (CLI + native GTK3/WebKitGTK Desktop Window).
#
# Usage:
#   packaging/linux/build-deb.sh <path-to-lscode-desktop-binary> <output.deb> [amd64|arm64]
set -euo pipefail

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
  echo "Usage: $0 <binary> <output.deb> [amd64|arm64]" >&2
  exit 1
fi

BIN="$1"
OUT="$2"
ARCH="${3:-$(dpkg --print-architecture)}"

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
chmod 0755 "$STAGE"
trap 'rm -rf "$STAGE"' EXIT

mkdir -p \
  "$STAGE/DEBIAN" \
  "$STAGE/usr/bin" \
  "$STAGE/usr/share/applications" \
  "$STAGE/usr/share/icons/hicolor/48x48/apps" \
  "$STAGE/usr/share/icons/hicolor/64x64/apps" \
  "$STAGE/usr/share/icons/hicolor/256x256/apps" \
  "$STAGE/usr/share/icons/hicolor/scalable/apps"

install -m 0755 "$BIN" "$STAGE/usr/bin/lscode"
ln -sf lscode "$STAGE/usr/bin/lscode-desktop"
install -m 0644 "$SCRIPT_DIR/lscode.desktop" "$STAGE/usr/share/applications/lscode.desktop"

ASSETS="$REPO_ROOT/packaging/store/assets"
[ -f "$ASSETS/Square44x44Logo.targetsize-48.png" ] && install -m 0644 "$ASSETS/Square44x44Logo.targetsize-48.png" "$STAGE/usr/share/icons/hicolor/48x48/apps/lscode.png"
[ -f "$ASSETS/Square44x44Logo.targetsize-64.png" ] && install -m 0644 "$ASSETS/Square44x44Logo.targetsize-64.png" "$STAGE/usr/share/icons/hicolor/64x64/apps/lscode.png"
[ -f "$ASSETS/Square44x44Logo.targetsize-256.png" ] && install -m 0644 "$ASSETS/Square44x44Logo.targetsize-256.png" "$STAGE/usr/share/icons/hicolor/256x256/apps/lscode.png"
[ -f "$REPO_ROOT/packaging/brand/logo-tile.svg" ] && install -m 0644 "$REPO_ROOT/packaging/brand/logo-tile.svg" "$STAGE/usr/share/icons/hicolor/scalable/apps/lscode.svg"

INSTALLED_KB="$(du -sk "$STAGE/usr" | cut -f1)"

cat > "$STAGE/DEBIAN/control" <<EOF
Package: lscode
Version: $VERSION
Section: devel
Priority: optional
Architecture: $ARCH
Installed-Size: $INSTALLED_KB
Maintainer: LessStrict <support@lessstrict.com>
Homepage: https://lessstrict.com/lscode
Depends: libwebkit2gtk-4.1-0, libgtk-3-0t64 | libgtk-3-0, ca-certificates
Recommends: xdg-desktop-portal, xdg-utils, wl-clipboard | xclip
Description: LS Code — AI coding agent for desktop and terminal
 LS Code is an open-source AI coding agent with a native desktop window
 (WebKitGTK on X11 and Wayland) and full terminal TUI/CLI sharing the same
 engine, sessions, Crew robots, Channels, Voice, and settings.
EOF

cat > "$STAGE/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -f -t /usr/share/icons/hicolor || true
fi
EOF
chmod 0755 "$STAGE/DEBIAN/postinst"

cat > "$STAGE/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -f -t /usr/share/icons/hicolor || true
fi
EOF
chmod 0755 "$STAGE/DEBIAN/postrm"

mkdir -p "$(dirname "$OUT")"
dpkg-deb --build --root-owner-group "$STAGE" "$OUT"
echo "Built $OUT (lscode $VERSION, $ARCH)"
