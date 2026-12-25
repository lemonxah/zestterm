#!/bin/bash
set -euo pipefail

USAGE="usage: [ZESTTERM_DESKTOP_ONLY=1] pkg/stage.sh DESTINATION [RELEASE_DIR]"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="${1:?$USAGE}"
BUILD="${2:-$ROOT/target/release}"

install -Dm755 "$BUILD/zestterm" "$DEST/bin/zestterm"
install -Dm644 "$ROOT/zestterm.desktop" "$DEST/share/applications/zestterm.desktop"
install -Dm644 "$ROOT/zestterm.svg" "$DEST/share/icons/hicolor/scalable/apps/zestterm.svg"
install -Dm644 "$ROOT/PROTOCOL.md" "$DEST/share/doc/zestterm/PROTOCOL.md"

if [ "${ZESTTERM_DESKTOP_ONLY:-}" != 1 ]; then
    install -Dm755 "$BUILD/zestterm-tty" "$DEST/bin/zestterm-tty"
    install -Dm644 "$ROOT/zestterm-tty.sh" "$DEST/share/zestterm/zestterm-tty.sh"
fi
