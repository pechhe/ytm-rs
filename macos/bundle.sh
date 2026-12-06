#!/bin/sh
# Make Peach Music.app from a built binary:
#   macos/bundle.sh target/release/ytm-rs 0.2.24 out [portable]
# With `portable`, the app keeps its data in a folder beside itself (see portable.txt).
# The app is signed ad hoc (there's no Developer ID), so macOS asks before its first
# launch: right-click it and pick Open, or run `xattr -dr com.apple.quarantine 'Peach Music.app'`.
# YTM_CODESIGN_IDENTITY signs it with a certificate instead: its identity then stays the same
# from build to build, so the Keychain keeps trusting it (see macos/install-local.sh).
set -e

bin=$1
version=$2
out=$3
kind=$4
[ -n "$bin" ] && [ -n "$version" ] && [ -n "$out" ] || { echo "usage: $0 <binary> <version> <out dir>"; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
app="$out/Peach Music.app"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/ytm-rs"
chmod 755 "$app/Contents/MacOS/ytm-rs"
# macOS wants numbers only: a nightly (0.2.34-nightly.20261110) shows as its base version.
sed "s/@VERSION@/${version%%-*}/g" "$here/Info.plist" > "$app/Contents/Info.plist"

# The full-resolution Dock and Finder icon.
cp "$here/../assets/icon/icon.icns" "$app/Contents/Resources/ytm-rs.icns"

# Before signing: the signature seals everything in Resources.
[ "$kind" = portable ] && cp "$here/portable.txt" "$app/Contents/Resources/portable.txt"

codesign --force --sign "${YTM_CODESIGN_IDENTITY:--}" "$app"
echo "Made $app"
