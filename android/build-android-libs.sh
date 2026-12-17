#!/usr/bin/env bash
# Builds Ratspeak Core's two Android libraries per ABI: libratspeak_host.so
# (the network service) into
# network-host/build/jniLibs, and libratspeak_core_lib.so (the network's
# window) into network-ui/build/jniLibs. Needs ANDROID_NDK_HOME.
#   build-android-libs.sh [--release] [abi ...]   (default: arm64-v8a)
set -euo pipefail
cd "$(dirname "$0")/.."

profile=debug
cargo_profile=()
if [[ "${1:-}" == "--release" ]]; then
    profile=release
    cargo_profile=(--release)
    # What a store build ships: one optimized, stripped unit per library.
    export CARGO_PROFILE_RELEASE_LTO=true CARGO_PROFILE_RELEASE_STRIP=true CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
    shift
fi
abis=("$@")
[[ ${#abis[@]} -gt 0 ]] || abis=(arm64-v8a)

: "${ANDROID_NDK_HOME:?set ANDROID_NDK_HOME}"
# The package carries exactly the ABIs built now.
rm -rf android/network-host/build/jniLibs android/network-ui/build/jniLibs
host_tag=$(uname -s | tr '[:upper:]' '[:lower:]')-x86_64
toolchain="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host_tag"
# CI's android-sdk-view.mjs verify --cargo-log checks this line.
echo "Building with Android NDK: $ANDROID_NDK_HOME"
api=28
target_dir=${CARGO_TARGET_DIR:-target}
case "$target_dir" in /*) ;; *) target_dir="$PWD/$target_dir" ;; esac
export CARGO_TARGET_DIR="$target_dir"

for abi in "${abis[@]}"; do
    case "$abi" in
        arm64-v8a) triple=aarch64-linux-android clang=aarch64-linux-android ;;
        armeabi-v7a) triple=armv7-linux-androideabi clang=armv7a-linux-androideabi ;;
        x86_64) triple=x86_64-linux-android clang=x86_64-linux-android ;;
        *) echo "unknown ABI: $abi" >&2; exit 2 ;;
    esac
    env_triple=$(echo "$triple" | tr '-' '_')
    upper_triple=$(echo "$env_triple" | tr '[:lower:]' '[:upper:]')
    export "CC_$env_triple=$toolchain/bin/${clang}${api}-clang"
    export "CXX_$env_triple=$toolchain/bin/${clang}${api}-clang++"
    export "AR_$env_triple=$toolchain/bin/llvm-ar"
    export "CARGO_TARGET_${upper_triple}_LINKER=$toolchain/bin/${clang}${api}-clang"

    cargo build --locked -p ratspeak-host-android --target "$triple" ${cargo_profile[@]+"${cargo_profile[@]}"}
    # The Tauri CLI builds with custom-protocol; so does this, so the window
    # serves its bundled pages and never a dev server.
    cargo build --locked --manifest-path src-tauri/Cargo.toml --lib --target "$triple" \
        --features tauri/custom-protocol ${cargo_profile[@]+"${cargo_profile[@]}"}

    host_out="android/network-host/build/jniLibs/$abi"
    ui_out="android/network-ui/build/jniLibs/$abi"
    mkdir -p "$host_out" "$ui_out"
    cp "$target_dir/$triple/$profile/libratspeak_host.so" "$host_out/"
    cp "$target_dir/$triple/$profile/libratspeak_core_lib.so" "$ui_out/"
    if [[ "$profile" == debug ]]; then
        "$toolchain/bin/llvm-strip" --strip-debug "$host_out/libratspeak_host.so" "$ui_out/libratspeak_core_lib.so"
    fi
    # The host links no C++ since its audio moved to Ratspeak; drop a copy an older build left.
    rm -f "$host_out/libc++_shared.so"
    ls -l "$host_out"/*.so "$ui_out"/*.so | awk '{printf "%8.1f MB  %s\n", $5/1048576, $NF}'
done
