#!/usr/bin/env bash
# beforeBundleCommand on macOS: builds ratspeakd for the bundle's target and
# stages the signed helper that bundle.macOS.files copies into the app.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tauri_dir="$(dirname "$here")"
root="$(dirname "$tauri_dir")"
out="$tauri_dir/target/host-helper/Ratspeak Core Host.app"

triple="${TAURI_ENV_TARGET_TRIPLE:-$(rustc -vV | sed -n 's/^host: //p')}"
profile=release
if [ "${TAURI_ENV_DEBUG:-}" = "true" ]; then
  profile=debug
fi
# The bundler signs with APPLE_SIGNING_IDENTITY, else the configured identity.
identity="${APPLE_SIGNING_IDENTITY:-$(plutil -extract bundle.macOS.signingIdentity raw -o - "$tauri_dir/tauri.conf.json")}"
# rustc and cc both read it: one macOS floor for Rust and the C it links (SMAppService needs 13).
MACOSX_DEPLOYMENT_TARGET="$(plutil -extract bundle.macOS.minimumSystemVersion raw -o - "$tauri_dir/tauri.conf.json")"
export MACOSX_DEPLOYMENT_TARGET
target_dir="$(cargo metadata --manifest-path "$root/Cargo.toml" --format-version 1 --no-deps |
  plutil -extract target_directory raw -o - -)"

build() {
  if [ "$profile" = "release" ]; then
    set -- "$1" --release
  fi
  cargo build --manifest-path "$root/Cargo.toml" --locked -p ratspeak-host --bin ratspeakd --target "$@"
}

if [ "$triple" = "universal-apple-darwin" ]; then
  build aarch64-apple-darwin
  build x86_64-apple-darwin
  binary="$target_dir/universal-apple-darwin/$profile/ratspeakd"
  mkdir -p "$(dirname "$binary")"
  lipo -create -output "$binary" \
    "$target_dir/aarch64-apple-darwin/$profile/ratspeakd" \
    "$target_dir/x86_64-apple-darwin/$profile/ratspeakd"
else
  build "$triple"
  binary="$target_dir/$triple/$profile/ratspeakd"
fi

# Proves the floor reached the link; a binary cargo kept from another floor fails here.
minos="$(vtool -show-build "$binary" | awk '$1 == "minos" { print $2 }' | sort -u)"
if [ "$minos" != "$MACOSX_DEPLOYMENT_TARGET" ]; then
  echo "$binary targets macOS ${minos:-unknown}, expected $MACOSX_DEPLOYMENT_TARGET" >&2
  exit 1
fi

mkdir -p "$(dirname "$out")"
bash "$here/assemble-host-helper.sh" "$binary" "$out" "$identity"
