#!/usr/bin/env bash
# beforeBuildCommand on Windows and Linux: builds ratspeakd and ratspeakctl for
# the app's target and stages them where bundle.externalBin expects them, so
# the installer puts them beside the app, where it starts the host from.
# Plain `cargo` builds of src-tauri on these systems need this run first.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tauri_dir="$(dirname "$here")"
root="$(dirname "$tauri_dir")"

triple="${TAURI_ENV_TARGET_TRIPLE:-$(rustc -vV | sed -n 's/^host: //p')}"
profile=release
if [ "${TAURI_ENV_DEBUG:-}" = "true" ] || [ "${1:-}" = "--debug" ]; then
  profile=debug
fi
target_dir="${CARGO_TARGET_DIR:-$root/target}"
suffix=""
case "$triple" in *windows*) suffix=".exe" ;; esac

flags=(--manifest-path "$root/Cargo.toml" --locked -p ratspeak-host --bin ratspeakd --bin ratspeakctl --target "$triple")
if [ "$profile" = "release" ]; then
  flags+=(--release)
fi
cargo build "${flags[@]}"

mkdir -p "$tauri_dir/binaries"
for name in ratspeakd ratspeakctl; do
  cp "$target_dir/$triple/$profile/$name$suffix" "$tauri_dir/binaries/$name-$triple$suffix"
done
