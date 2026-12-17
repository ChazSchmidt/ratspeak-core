# Browser access

The optional desktop `web-gateway` feature lets another device use Ratspeak
through Ratspeak Core on this computer. It is included in default host
builds and starts disabled. Hosting is unavailable on Android and iOS. Browser
access needs a matching Ratspeak web bundle; a missing or changed bundle fails
with an explanation rather than exposing an arbitrary directory.

## Pair a browser

In Ratspeak Core, open **Settings → Browser access**. Select the listening
IP, port, and address visitors will use. The initial address is loopback;
another device needs this computer's LAN IP or a hostname it can resolve. A
stable LAN address avoids having to replace local certificate trust after an
address change. Save with **Allow browser access** enabled.

Use HTTPS and establish certificate trust first. Copy the address or show its
QR, then open it on the other device. The QR contains the public address only.
Choose **Pair a browser** on the host, request access in the browser, and compare
the six-digit code on both screens. Approve that exact request on the host.
The code alone cannot authorize access. Pairing closes after five minutes.

An approved browser can read and send messages as the active identity. It can
use contacts, conversation threads, Channels, Games, photos, files, paper
messages, QR image/link import and received voice-message playback. Network
administration, identity creation/backup/switching, firmware, calls, microphone
recording and native hardware controls stay on the host. Browser appearance
and message presentation preferences do not change the host's preferences.

Sessions are temporary: thirty minutes idle, at most eight hours. Polling and
reconnects do not extend them. Closing pairing cancels pending requests, while
**Revoke** ends an approved session. **Revoke all browser access** ends every
session and closes pairing. Locking or switching identity, restarting the host,
or changing browser-access settings also ends sessions. The browser must pair
again. No remembered-device credentials are written to the profile.

**End access** clears the browser view and requests revocation. If the browser
is offline, it clears its view and records a non-private sign-out intention;
revocation is retried before reopening Ratspeak when connectivity returns.
The host's normal expiry still applies while it is unreachable. Use Revoke on
the host for immediate server-side revocation.

## HTTPS choices

**Local trust certificate:** Ratspeak Core creates a unique local CA for the selected
hostname or IP and a server certificate for that name. Transfer the *public*
certificate shown on the host using a trusted method, compare its SHA-256
fingerprint, and trust it on the browser device through that device's trust
settings. Never transfer a private key. Local setup and leaf renewal make no
online request. The host renews its ninety-day leaf before expiry. Replacing
local trust creates new files and ends sessions; earlier files are retained.
Trust the new certificate on each device and remove obsolete trust through
the device's own settings.

**Your certificate:** Supply absolute paths on the host to a PEM certificate
chain and matching PEM private key, and use the certificate's hostname/IP as
the browser address. An organization can supply a certificate already trusted
by its managed computers. A public CA certificate can also be used. Obtaining
and renewing it is managed outside Ratspeak. Ratspeak Core reloads the supplied files
and refuses invalid, expired, future-dated or mismatched certificates.

**Your HTTPS reverse proxy:** Bind the backend to loopback and set the exact
external HTTPS origin, such as `https://messenger.example.org`. The proxy owns
certificate issuance and renewal. Preserve that external `Host` and `Origin`,
support WebSocket upgrades, forward `/_gateway/` and the page/assets, and disable
caching. Forwarded-host headers are not used to authorize requests. Keep the
backend private. Pairing is still required.

Some work/school devices prevent changes to certificate trust. Use a certificate
they already trust or a trusted HTTPS proxy in that case. Ratspeak does not
automatically contact an online certificate service.

**Opt-in HTTP:** Select HTTP and acknowledge the warning to allow an
unencrypted connection. People on the LAN can read or change messages, files,
the page itself and browser session credentials. Reticulum encryption protects
the mesh connection, not this hop. The warning stays visible while using
Ratspeak. HTTP and HTTPS sessions are separate; HTTPS never downgrades
automatically.

## Build and install the web assets

From the matching Ratspeak source checkout, with Node 22:

```sh
node scripts/release/build-web-bundle.mjs --network ../ratspeak-core \
  --out /absolute/path/to/a-new-output-directory
```

This compiles static assets only. It starts no host or HTTP server. The new
directory contains `messenger-web/` and `network-web.tauri.json`. Existing output
directories are refused. The bundle contains a hash manifest and exact Ratspeak Core
API version. It reuses the Ratspeak sources and its canonical Rust
channel-share parser; there is no separately maintained web UI.

While Browser access is not offered, Ratspeak Core's desktop installers carry no
web assets. Passing the generated Tauri overlay to Ratspeak Core's bundle
(`cargo tauri build --config network-web.tauri.json`) adds them. For a headless installation, place `messenger-web/` beside
`ratspeakd`, or select its absolute directory in Browser access. Headless host
compilation does not require a Ratspeak checkout. The optional fourth
argument to `package-headless.sh` includes a prebuilt bundle in its archive.

Headless administration uses the same local commands as Ratspeak Core: query
`api_browser_access`, configure `set_browser_access`, open
`open_browser_pairing`, approve a `requestId` with `approve_browser`, or use
`deny_browser`, `rename_browser`, `close_browser_pairing`, `revoke_browser` and
`revoke_all_browsers`. `ratspeakctl help <command>` describes each typed
argument. Always select the intended profile with `--data-dir`.

## Transport and storage

The gateway serves the local bundle, an authenticated JSON/binary API and a
CSRF-bound WebSocket event stream. Credentials travel in host-only HttpOnly
cookies; CSRF tokens and replay cursors remain in page memory. Exact Host and
Origin checks, explicit command/event capabilities, identity-generation
fencing and revocation checks also apply to replay and response chunks.
Host-only diagnostics are projected to a generic browser warning.

Private responses use `no-store`. There is no service worker or offline message
cache. Identity details, drafts, message caches and media URLs stay in page
memory and are cleared when access ends; browser back/forward restoration
reloads the page. Display preferences may remain in browser storage. Files a
person explicitly downloads are managed by that browser/device.
