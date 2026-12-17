#!/usr/bin/env bash
# Packs one target's ratspeakd and ratspeakctl with the notices they need into
# dist/headless/ratspeakd-<version>-<target>.{tar.gz|zip}.
# Usage: package-headless.sh VERSION TARGET BIN_DIR [MESSENGER_WEB_DIR]
set -euo pipefail

version="${1:?usage: package-headless.sh VERSION TARGET BIN_DIR}"
target="${2:?usage: package-headless.sh VERSION TARGET BIN_DIR}"
bin_dir="${3:?usage: package-headless.sh VERSION TARGET BIN_DIR}"
web_bundle="${4:-}"
case "$version$target" in
  */*|*\\*) echo "version and target must not contain path separators" >&2; exit 1 ;;
esac

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
name="ratspeakd-${version}-${target}"
out="$root/dist/headless"
stage="$(mktemp -d)/$name"
mkdir -p "$stage/third-party" "$out"

exe=""
case "$target" in *windows*) exe=".exe" ;; esac
for binary in ratspeakd ratspeakctl; do
  test -x "$bin_dir/$binary$exe" || { echo "missing $bin_dir/$binary$exe" >&2; exit 1; }
  cp "$bin_dir/$binary$exe" "$stage/"
done
cp "$root/LICENSE" "$root/NOTICE" "$stage/"
# The host links opus, codec2 and btleplug; their notices travel with it.
cp -R "$root/third_party/." "$stage/third-party/"
if [ -n "$web_bundle" ]; then
  test -f "$web_bundle/ratspeak-web.json" || { echo "missing Messenger web manifest" >&2; exit 1; }
  cp -R "$web_bundle" "$stage/messenger-web"
fi
# Linux: what the system must provide, read from the binary itself.
requirements=""
case "$target" in
  *linux*)
    mapfile -t libraries < <(readelf -d "$stage/ratspeakd" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' |
      grep -Ev '^(ld-linux.*|libc|libm|libdl|libpthread|librt|libgcc_s)\.so' | sort -u)
    glibc="$(readelf -V "$stage/ratspeakd" "$stage/ratspeakctl" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -n 1)"
    debian=() fedora=()
    for library in "${libraries[@]}"; do
      case "$library" in
        libpcsclite.so.1) debian+=(libpcsclite1) fedora+=(pcsc-lite-libs) ;;
        libasound.so.2) debian+=(libasound2) fedora+=(alsa-lib) ;;
        libudev.so.1) debian+=(libudev1) fedora+=(systemd-libs) ;;
        libdbus-1.so.3) debian+=(libdbus-1-3) fedora+=(dbus-libs) ;;
        *) echo "no package known for $library; add it to package-headless.sh" >&2; exit 1 ;;
      esac
    done
    requirements="
On Linux it needs glibc ${glibc#GLIBC_} or newer and ${libraries[*]}:
  Debian, Ubuntu, Raspberry Pi OS: sudo apt install ${debian[*]}
  Fedora: sudo dnf install ${fedora[*]}"
    if [[ " ${debian[*]} " == *" libasound2 "* ]]; then
      requirements+="
  On Ubuntu 24.04 and later, the ALSA package is libasound2t64."
    fi
    ;;
esac
cat >"$stage/README.txt" <<EOF
Ratspeak Core host ${version} (${target})

ratspeakd     the Ratspeak Core host: it runs the Reticulum node and serves
              Ratspeak and other clients over a local socket.
ratspeakctl   talks to a running host: ratspeakctl help, ratspeakctl host_info,
              ratspeakctl events, ratspeakctl stop.

Both use the Ratspeak profile unless given --data-dir or RATSPEAK_DATA_DIR.
The protocol is described in docs/host-protocol.md in the source repository.
${requirements}
EOF

archive=""
case "$target" in
  *apple-darwin*)
    # A zip is what notarytool accepts; ditto keeps the signatures intact.
    archive="$out/$name.zip"
    rm -f "$archive"
    ditto -c -k --keepParent "$stage" "$archive"
    ;;
  *windows*)
    archive="$out/$name.zip"
    rm -f "$archive"
    (cd "$(dirname "$stage")" && 7z a -tzip -bd "$archive" "$name" >/dev/null)
    ;;
  *)
    archive="$out/$name.tar.gz"
    tar -C "$(dirname "$stage")" -czf "$archive" "$name"
    ;;
esac
echo "$archive"
