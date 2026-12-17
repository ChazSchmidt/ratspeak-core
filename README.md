<div align="center">

<img src="src-tauri/icons/128x128.png" width="88" height="88" alt="Ratspeak Core logo">

# Ratspeak Core

The network app and host for [Ratspeak](https://github.com/ratspeak/Ratspeak).

[Download](https://ratspeak.org/download.html) |
[Docs](https://docs.ratspeak.org/) |
[Ratspeak](https://github.com/ratspeak/Ratspeak) |
[rsReticulum](https://github.com/ratspeak/rsReticulum) |
[rsLXMF](https://github.com/ratspeak/rsLXMF) |
[rsLXST](https://github.com/ratspeak/rsLXST)

[![License: Reticulum License](https://img.shields.io/badge/license-Reticulum%20License-blue.svg)](LICENSE)
[![Rust 1.90+](https://img.shields.io/badge/rust-1.90%2B-orange.svg)](https://www.rust-lang.org)

</div>

## What it is

Ratspeak Core runs your [Reticulum](https://github.com/markqvist/Reticulum)
network: your identities, connections, radios, and backups. Ratspeak, the
messenger, is a client of it, and so can other apps on the same device be. It
keeps you reachable while Ratspeak is closed.

It has two parts:

- **The host**, `ratspeakd`: one long-lived process per profile that owns the
  database, the identities, and the network interfaces. Apps talk to it over a
  local socket.
- **The app**: Network, Identity, Hosting, Activity, and Settings, for
  everything the host does.

Both run on [rsReticulum](https://github.com/ratspeak/rsReticulum) and
[rsLXMF](https://github.com/ratspeak/rsLXMF), Rust ports of Reticulum and
[LXMF](https://github.com/markqvist/LXMF).

## Platforms

- **macOS, Windows, and Linux**: a menu bar or tray app that starts at login.
- **Android**: its own app, installed beside Ratspeak.
- **iPhone and iPad**: its own app, which keeps the network running in the
  background.
- **Servers**: `ratspeakd` and `ratspeakctl` on their own, with no window.

Platform notes:

- iPhone and iPad have no general USB serial, so radios connect over
  Bluetooth.
- On Windows, Bluetooth Peer cannot advertise yet.
- On Linux, Bluetooth Peer needs BlueZ with GATT server and LE advertising
  support.

## Get it

- Desktop: [ratspeak.org/download.html](https://ratspeak.org/download.html).
- Android: the download page, or the APK for your device from
  [Releases](https://github.com/ratspeak/ratspeak-core/releases).
- iPhone and iPad: [ratspeak.org/download.html](https://ratspeak.org/download.html).
- Servers: the `ratspeakd` archive for your platform from
  [Releases](https://github.com/ratspeak/ratspeak-core/releases).

Each release lists the SHA-256 of every file in its `checksums-*.txt`.

## The headless host

`ratspeakd` runs the host; `ratspeakctl` talks to it from a terminal.

```bash
ratspeakd --data-dir ~/ratspeak-server &
ratspeakctl --data-dir ~/ratspeak-server api_setup_create '{"displayName":"My server"}'
ratspeakctl --data-dir ~/ratspeak-server api_setup_restart   # start the network with the new identity
ratspeakctl commands            # every command, from the host's contract
ratspeakctl help <command>      # its arguments and reply
ratspeakctl --data-dir ~/ratspeak-server events
ratspeakctl --data-dir ~/ratspeak-server stop
```

Without `--data-dir` (or `RATSPEAK_DATA_DIR`), both use the profile Ratspeak
uses on that computer. `ratspeakctl pair` shares the computer's page with
Ratspeak Core on an iPhone or iPad. The protocol is described in
[docs/host-protocol.md](docs/host-protocol.md).

## The API crates

Apps that talk to the host use these crates, which live in this repository:

- `ratspeak-api`: the typed contract. Every command with its arguments and
  reply, every event with its payload.
- `ratspeak-ipc`: the frames, the handshake, and the socket transport.
- `ratspeak-ipc-client`: `HostClient`, and `HostLink`, which reconnects on its
  own.

The API is versioned 1.x (now 1.1): changes within 1.x are additive, and a
host accepts apps built against its own minor version and the one before it. A
host and an app that don't share a version say which one to update.

## Build from source

Ratspeak Core builds from a folder of sibling checkouts:

```bash
mkdir ratspeak-src && cd ratspeak-src
git clone https://github.com/ratspeak/rsReticulum
git clone https://github.com/ratspeak/rsLXMF
git clone https://github.com/ratspeak/rsLXST
git clone https://github.com/ratspeak/lrgp-rs
git clone https://github.com/ratspeak/ratspeak-core
cd ratspeak-core

# The headless host
cargo build --release -p ratspeak-host --bin ratspeakd --bin ratspeakctl

# The app (Tauri CLI 2.12)
cd src-tauri && cargo tauri dev
```

On Windows and Linux, run `bash src-tauri/scripts/build-host-sidecar.sh --debug`
from the repository root before `cargo tauri dev`. A development build opens
your real profile unless given `--data-dir` or `RATSPEAK_DATA_DIR`, so point it
at a throwaway folder.

- Android: `android/build-network-apk.sh --release` (needs `ANDROID_HOME`,
  `ANDROID_NDK_HOME`, and Java 17) writes the APK to `dist/android/`.
- iPhone and iPad: `ios/build-device.sh` builds a signed app with Xcode.

To reproduce a release, download its `RatspeakCore-vX.Y.Z-source.tar.gz` (every
repository at its pinned commit, with vendored crates; hash in
`checksums-source.txt`) and build offline, or check out its `vX.Y.Z` tag here and
the commits `release/dependency-set.json` names in each sibling.
`node scripts/release/source-integrity.mjs verify-local` checks them before a build.

## License

Ratspeak Core is licensed under the [Reticulum License](LICENSE), Copyright (c) 2026
Ratspeak LLC. It is built on rsReticulum and rsLXMF, ports of Mark Qvist's
reference implementations of Reticulum and LXMF that carry his copyright under
the same license, and on rsLXST, a port of LXST used under a separate
non-commercial license from its author, so builds that include voice are
non-commercial. The bridge (`crates/ratspeak-bridge` and
`crates/ratspeak-bridge-runtime`) is licensed separately, under the
[PolyForm Noncommercial License 1.0.0](crates/ratspeak-bridge/LICENSE.md);
for commercial use, contact mail@ratspeak.org. The notices are in
[NOTICE](NOTICE) and in the app under Settings › About › Licenses.
