#!/usr/bin/env bash
# Ratspeak Core's AppImage carries the app and its host. This checks the
# contents, smoke-tests the bundled host on a throwaway profile, and checks that
# the app starts from the AppImage and stays up. Before its first-run agreement
# Ratspeak Core starts no host, so the host is started directly.
# Usage: smoke-appimage.sh RATSPEAK_CORE_APPIMAGE
set -euo pipefail

appimage="$(realpath "${1:?usage: smoke-appimage.sh RATSPEAK_CORE_APPIMAGE}")"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d)"
profile="$work/profile"
app_pid=""
core=""
# shellcheck disable=SC2329 # run by the EXIT trap
cleanup() {
  [[ -z "$core" ]] || kill "$core" 2>/dev/null || true
  [[ -z "$app_pid" ]] || kill "$app_pid" 2>/dev/null || true
  [[ -z "$app_pid" ]] || wait "$app_pid" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

(cd "$work" && "$appimage" --appimage-extract >/dev/null)
for binary in ratspeak-core ratspeakd ratspeakctl; do
  test -x "$work/squashfs-root/usr/bin/$binary" || { echo "AppImage lacks usr/bin/$binary" >&2; exit 1; }
done
[[ ! -e "$work/squashfs-root/usr/bin/ratspeak" ]] ||
  { echo "Ratspeak Core's AppImage carries usr/bin/ratspeak: Ratspeak is its own download" >&2; exit 1; }
bash "$here/smoke-host.sh" "$work/squashfs-root/usr/bin/ratspeakd" "$work/squashfs-root/usr/bin/ratspeakctl"
# Again on a system without the build's -dev packages: only ALSA, which every
# desktop has, and the AppImage's libraries, as AppRun gives them.
if [[ -n "${GITHUB_ACTIONS:-}" ]] || command -v docker >/dev/null 2>&1; then
  docker run --rm -v "$work/squashfs-root:/app:ro" -v "$here/smoke-host.sh:/smoke-host.sh:ro" \
    ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391 bash -euc '
      apt-get update -qq >/dev/null
      apt-get install -y -qq --no-install-recommends libasound2t64 >/dev/null
      LD_LIBRARY_PATH=/app/usr/lib bash /smoke-host.sh /app/usr/bin/ratspeakd /app/usr/bin/ratspeakctl'
else
  echo "Skipping the clean-system host check: docker is missing" >&2
fi

descends_from_launch() {
  local pid="$1"
  while [[ -n "$pid" && "$pid" -gt 1 ]]; do
    [[ "$pid" == "$app_pid" ]] && return 0
    pid="$(awk '/^PPid:/ {print $2}' "/proc/$pid/status" 2>/dev/null)" || return 1
  done
  return 1
}
launched_core() {
  local pid
  for pid in $(pgrep -x ratspeak-core); do
    if descends_from_launch "$pid" && [[ "$(readlink "/proc/$pid/exe")" == */usr/bin/ratspeak-core ]]; then
      echo "$pid"
      return 0
    fi
  done
  return 1
}

# Extract-and-run keeps the runner off FUSE; AppRun still dispatches the same way.
mkdir -p "$profile"
APPIMAGE_EXTRACT_AND_RUN=1 RATSPEAK_DATA_DIR="$profile" \
  xvfb-run -a "$appimage" --background >"$work/network-app.log" 2>&1 &
app_pid=$!
for _ in $(seq 1 60); do
  core="$(launched_core)" && break
  kill -0 "$app_pid" 2>/dev/null || break
  sleep 1
done
if [[ -z "$core" ]]; then
  echo "Ratspeak Core never started from the AppImage:" >&2
  cat "$work/network-app.log" >&2
  exit 1
fi
sleep 10
if ! kill -0 "$core" 2>/dev/null; then
  echo "Ratspeak Core from the AppImage exited:" >&2
  cat "$work/network-app.log" >&2
  exit 1
fi
echo "Ratspeak Core started from the AppImage and stayed up"
