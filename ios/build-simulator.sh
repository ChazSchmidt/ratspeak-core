#!/usr/bin/env bash
# Builds Ratspeak Core for the iOS Simulator (`debug`) and prints the .app.
# A packet tunnel never runs in the Simulator, so the window shows the host
# gate there; the build checks everything up to the device.
#   build-simulator.sh [--release] [--derived-data DIR]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")

configuration=debug
derived=${RATSPEAK_IOS_DERIVED_DATA:-$repo/target/ios-derived-data}
while [[ $# -gt 0 ]]; do
    case "$1" in
        --release) configuration=release; shift ;;
        --derived-data) derived=$2; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
case "$derived" in /*) ;; *) derived="$PWD/$derived" ;; esac

xcodebuild -project "$repo/src-tauri/gen/apple/ratspeak-core.xcodeproj" \
    -scheme ratspeak-core_iOS -configuration "$configuration" \
    -destination 'generic/platform=iOS Simulator' -derivedDataPath "$derived" build
echo "$derived/Build/Products/$configuration-iphonesimulator/Ratspeak Core.app"
