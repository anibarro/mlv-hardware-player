#!/bin/sh
# Wraps the program into "MLV Player.app": make-app.sh PROGRAM FOLDER
set -e
here=$(dirname "$0")
app="$2/MLV Player.app/Contents"
version=$("$1" --version | cut -d' ' -f2)
mkdir -p "$app/MacOS" "$app/Resources"
cp "$1" "$app/MacOS/mlv-player"
cp "$here/icon.icns" "$here/../LICENSE" "$app/Resources/"
sed "s/VERSION/$version/" "$here/Info.plist" > "$app/Info.plist"
# Signed without an Apple account: enough to run, not enough to be trusted.
codesign --force --sign - "$2/MLV Player.app"
codesign --verify --strict "$2/MLV Player.app"
