#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")"
BIN="$HOME/.local/bin"
SHARE="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$BIN" "$SHARE/applications" "$SHARE/icons"

cp -r --remove-destination bin/. "$BIN/"
cp -r --remove-destination share/icons/. "$SHARE/icons/"
sed "s|^Exec=\(.*\)|Exec=\"$BIN/\1\"|; s|^TryExec=\(.*\)|TryExec=$BIN/\1|" \
    share/applications/zestterm.desktop > "$SHARE/applications/zestterm.desktop"

echo "zestterm is in $BIN"
