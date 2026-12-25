#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/../.."
[ "${ZESTTERM_INNER:-}" = 1 ] || exec pkg/container.sh appimage "${1:-ubuntu:22.04}" pkg/appimage/build-appimage.sh

VERSION=$(grep '^version' Cargo.toml | head -1 | sed 's/.*"\(.*\)".*/\1/')
APPDIR="$CARGO_TARGET_DIR/AppDir"
OUT="$PWD/target/packages"
NAME="zestterm-$VERSION-x86_64.AppImage"

cargo build --release --locked --no-default-features
rm -rf "$APPDIR"
mkdir -p "$OUT"
ZESTTERM_DESKTOP_ONLY=1 pkg/stage.sh "$APPDIR/usr" "$CARGO_TARGET_DIR/release"
pkg/tarball/build-tarball.sh "$APPDIR/usr" "$VERSION"

SYSTEM="/usr/lib/$(gcc -print-multiarch)"
for lib in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1 libX11-xcb.so.1 libXfixes.so.3 libXi.so.6 libwayland-client.so.0; do
    install -Dm644 "$SYSTEM/$lib" "$APPDIR/usr/lib/fallback/$lib/$lib"
done
for package in libxkbcommon0 libxkbcommon-x11-0 libxcb-xkb1 libx11-xcb1 libxfixes3 libxi6 libwayland-client0; do
    install -Dm644 "/usr/share/doc/$package/copyright" "$APPDIR/usr/share/doc/$package/copyright"
done

install -Dm644 LICENSE "$APPDIR/usr/share/doc/zestterm/LICENSE"
install -m755 pkg/appimage/AppRun "$APPDIR/AppRun"
cp "$APPDIR/usr/share/applications/zestterm.desktop" "$APPDIR/zestterm.desktop"
rsvg-convert -w 256 -h 256 zestterm.svg -o "$APPDIR/zestterm.png"
cp "$APPDIR/zestterm.png" "$APPDIR/.DirIcon"

cd "$OUT"
rm -f "$NAME" "$NAME.zsync"
ARCH=x86_64 VERSION="$VERSION" appimagetool --runtime-file /opt/runtime-x86_64 "$APPDIR" "$NAME"
