#!/usr/bin/env bash
# Wraps ratspeakd in the helper app that Ratspeak Core carries at
# Contents/Helpers. It is signed here, on its own: the bundler signs only the
# outer app, which seals the helper's signature as it finds it.
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <ratspeakd> <output .app> <signing identity, or - for ad hoc>" >&2
  exit 2
fi
binary="$1"
app="$2"
identity="$3"
case "$app" in
  *.app) ;;
  *) echo "output must be an .app path: $app" >&2; exit 2 ;;
esac

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tauri_dir="$(dirname "$here")"
version="$(plutil -extract version raw -o - "$tauri_dir/tauri.conf.json")"
minimum_macos="$(plutil -extract bundle.macOS.minimumSystemVersion raw -o - "$tauri_dir/tauri.conf.json")"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$here/host-helper/Info.plist" "$app/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$app/Contents/Info.plist"
plutil -replace LSMinimumSystemVersion -string "$minimum_macos" "$app/Contents/Info.plist"
cp "$binary" "$app/Contents/MacOS/ratspeakd"
cp "$tauri_dir/icons/icon.icns" "$app/Contents/Resources/icon.icns"

sign=(codesign --force --sign "$identity" --options runtime
  --entitlements "$here/host-helper/Entitlements.plist")
# Notarization needs a secure timestamp; an ad hoc signature cannot carry one.
if [ "$identity" != "-" ]; then
  sign+=(--timestamp)
fi
"${sign[@]}" "$app"
codesign --verify --strict "$app"
