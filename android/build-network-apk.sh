#!/usr/bin/env bash
# Builds Ratspeak Core for Android (org.ratspeak.core): its native
# libraries (build-android-libs.sh), then the APK, which it checks (JNI
# boundary, 16 KB alignment) and copies to --out (default dist/android/). A release build is signed
# with android/keystore.properties when present, else with the local debug
# keystore (~/.android/debug.keystore), the key Ratspeak's local builds use.
# Needs ANDROID_HOME, ANDROID_NDK_HOME and Java 17.
#   build-network-apk.sh [--release] [--out FILE] [abi ...]   (default: arm64-v8a)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")

variant=debug
libs=()
out=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --release) variant=release; libs+=(--release); shift ;;
        --out) out=$2; shift 2 ;;
        *) break ;;
    esac
done
abis=("$@")
[[ ${#abis[@]} -gt 0 ]] || abis=(arm64-v8a)
if [[ -z "$out" ]]; then
    name=ratspeak-core.apk
    [[ "$variant" == debug ]] && name=ratspeak-core-debug.apk
    out="$repo/dist/android/$name"
fi

"$here/build-android-libs.sh" ${libs[@]+"${libs[@]}"} "${abis[@]}"

gradle=(--no-daemon --warning-mode all)
if [[ "$variant" == release && ! -f "$here/keystore.properties" ]]; then
    gradle+=(-PratspeakLocalDebugSigning=true)
    # A debug-key build trusts only its own key; store builds need the pins.
    export RATSPEAK_TEST_SIGNING=1
fi
task=assembleDebug
[[ "$variant" == release ]] && task=assembleRelease
"$here/gradlew" -p "$here" "${gradle[@]}" ":network-app:$task"

apk="$here/network-app/build/outputs/apk/$variant/network-app-$variant.apk"
python3 "$repo/scripts/release/assert-android-jni-boundaries.py" archive "$apk"
python3 "$repo/scripts/release/assert-android-page-alignment.py" "$apk"
mkdir -p "$(dirname "$out")"
cp "$apk" "$out"
ls -l "$out" | awk '{printf "%8.1f MB  %s\n", $5/1048576, $NF}'
