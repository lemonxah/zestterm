#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/../.."
[ "${ZESTTERM_INNER:-}" = 1 ] || exec pkg/container.sh deb "${1:-debian:12}" pkg/deb/build-deb.sh

VERSION=$(grep '^version' Cargo.toml | head -1 | sed 's/.*"\(.*\)".*/\1/; s/-/~/')
ARCH=$(dpkg --print-architecture)
FULL="$VERSION-$SUFFIX"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
TREE="$WORK/zestterm"
OUT="$PWD/target/packages"

cargo build --release --locked
mkdir -p "$TREE/DEBIAN" "$WORK/debian" "$OUT"
pkg/stage.sh "$TREE/usr" "$CARGO_TARGET_DIR/release"
install -Dm644 LICENSE "$TREE/usr/share/doc/zestterm/copyright"

printf 'Source: zestterm\n\nPackage: zestterm\nArchitecture: any\n' > "$WORK/debian/control"
BINARIES=("$TREE/usr/bin/zestterm" "$TREE/usr/bin/zestterm-tty")
LIBRARIES=$(cd "$WORK" && dpkg-shlibdeps -O "${BINARIES[@]}" | sed -n 's/^shlibs:Depends=//p')
WINDOW="fontconfig, libegl1, libvulkan1, libwayland-client0, libwayland-egl1, libx11-6, libx11-xcb1, libxcb1, libxfixes3, libxi6, libxkbcommon-x11-0, mesa-vulkan-drivers | libgl1-mesa-dri"

cat > "$TREE/DEBIAN/control" <<EOF
Package: zestterm
Version: $FULL
Section: x11
Priority: optional
Architecture: $ARCH
Depends: $LIBRARIES, $WINDOW
Recommends: git, libnotify-bin, xdg-utils
Installed-Size: $(du -sk "$TREE" | cut -f1)
Maintainer: lemonxah <lemonxah@users.noreply.github.com>
Homepage: https://github.com/lemonxah/zestterm
Description: GPU terminal emulator
 A terminal emulator drawn with the GPU. It has tabs, split panes, sessions
 that keep running without a window, images, vim motions, themes and a status
 line. zestterm-tty shows the same terminal on a text console without a desktop.
EOF

dpkg-deb --build --root-owner-group "$TREE" "$OUT/zestterm_${FULL}_$ARCH.deb"
