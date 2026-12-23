#!/bin/sh
# Wraps the program into "MLV Player.app", with the thumbnails and clip details
# for Finder: make-app.sh PROGRAM FINDER_LIBRARY FOLDER
# Signed without an Apple account: enough to run, not enough to be trusted.
set -e
here=$(dirname "$0")
library=$2
bundle="$3/MLV Player.app"
app="$bundle/Contents"
version=$("$1" --version | cut -d' ' -f2)

plist() { sed "s/VERSION/$version/" "$1" > "$2/Info.plist"; }
compile() {
	clang -arch arm64 -arch x86_64 -mmacosx-version-min=11.0 -O2 -Wall -Werror -fobjc-arc -fvisibility=hidden \
		-dead_strip -framework Foundation "$@" "$library"
}

mkdir -p "$app/MacOS" "$app/Resources"
cp "$1" "$app/MacOS/mlv-player"
cp "$here/icon.icns" "$here/../LICENSE" "$here/../THIRD-PARTY-LICENSES.txt" "$app/Resources/"
plist "$here/Info.plist" "$app"

thumbnail="$app/PlugIns/Thumbnail.appex"
mkdir -p "$thumbnail/Contents/MacOS"
plist "$here/thumbnail/Info.plist" "$thumbnail/Contents"
compile -fapplication-extension -e _NSExtensionMain -framework CoreGraphics -framework QuickLookThumbnailing \
	"$here/thumbnail/thumbnail.m" -o "$thumbnail/Contents/MacOS/thumbnail"
codesign --force --sign - --entitlements "$here/thumbnail/sandbox.entitlements" "$thumbnail"

details="$app/Library/Spotlight/MLV.mdimporter"
mkdir -p "$details/Contents/MacOS" "$details/Contents/Resources"
plist "$here/spotlight/Info.plist" "$details/Contents"
cp -R "$here/spotlight/schema.xml" "$here/spotlight/"*.lproj "$details/Contents/Resources/"
compile -bundle -framework CoreServices "$here/spotlight/spotlight.m" -o "$details/Contents/MacOS/spotlight"
codesign --force --sign - "$details"

codesign --force --sign - "$bundle"
codesign --verify --deep --strict "$bundle"
