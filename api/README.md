# Rust API

Ratspeak Core is an application, not a reusable Rust SDK. Three packages are
for other apps that talk to the host, and are published from this repository:
`ratspeak-api` (the typed contract), `ratspeak-ipc` (the frames, handshake and
transport) and `ratspeak-ipc-client` (the client). Their compatibility follows
`API_VERSION` (see Wire contract). The other Rust packages are
application-internal and `publish = false`. Their public items coordinate the
host, its IPC contract, the app shells and tests; they are not a third-party
SemVer promise.

Internal boundaries still matter. Ratspeak uses the recommended component
paths for LXMF messages (`lxmf_core::message_api`), LXST telephony service
construction (`TelephonyService::registered`), and LRGP protocol values
(`lrgp::protocol`) while leaving component implementation APIs under their
owners' stability policies.

Process startup must call
`ratspeak_runtime::lxmf::initialize_storage_namespace(data_root)` before
constructing configuration, opening the database pool, or opening identity and
network storage. `ratspeak_host::init_core` performs this step automatically,
taking the profile owner lock first. Next, before reconciling, and after
refusing a linked `.ratspeak`, it reads the database's schema version over a
short-lived read-only connection (`ratspeak_db::refuse_newer_database`). A
database written by a newer build fails with `NewerSchema`, and one whose
version cannot be read fails too. The check never writes to the database. With
no WAL or journal file beside it, it opens the file as immutable wherever an
SQLite URI can name the path, which leaves no side files; otherwise it reads
through the side files already there. `ratspeak_db::init_schema` applies the
same check, and creates a schema and its version row in one transaction.
Standalone runtime callers and test fixtures must do it explicitly. Live
`LxmfManager` rebuilds validate completed namespace markers; they never repair
or republish active roots. An incomplete namespace is recovered at the next
initial startup, before those file users exist.

Factory reset stops the identity/storage workers before calling
`clear_identity_storage_namespace`. Reset preserves the established database
and identities roots, records its full child wipe in the outside namespace
marker, and fences new imports while cleanup is pending. Initial startup can
finish a recorded reset; successful completion retires that pending state
before deliberately restored identities are accepted.

- `ratspeak-common` contains shared domain and configuration contracts;
- `ratspeak-db` owns application persistence;
- `ratspeak-runtime` owns Reticulum, LXMF, voice, and game orchestration;
- `ratspeak-host` runs that runtime as the host process (`ratspeakd`): the
  command registry, the event bus and the IPC server;
- `ratspeak-ipc` is the host/client contract and transport, and
  `ratspeak-ipc-client` the client both apps use;
- `ratspeak-diagnostics` is the shared logging policy;
- `ratspeak-shell` is the Tauri glue both apps share; and
- the standalone `ratspeak-core` shell is the network app.

`rsnode-update` is the exception: the rsNode firmware-transfer wire formats,
shared with the rsNode firmware and `rsnode-client`. It is `no_std`, keeps its
own MSRV (Rust 1.85) and manifest fields so firmware can depend on it by path,
and is tiered `provisional`: its API grows by addition.

## Wire contract

What the host and its apps exchange has its own version, `API_VERSION` in
`ratspeak-api`, now 1.1. Within 1.x every change is additive, and a host
accepts apps built against its own minor version and the one before it; a
breaking change bumps the major version. The host reports its version in its
welcome and `host_info`; each app sends the range it works with, and a mismatch
names the app to update.

- `wire-contract.json` holds the JSON Schema of every command's arguments, as
  the host reads them, and of every reply and event payload, as the host sends
  them, keyed by wire name.
- The `wire_contract` test fails while that snapshot is stale. After a
  deliberate change, regenerate it with
  `RATSPEAK_WRITE_WIRE_CONTRACT=1 cargo test -p ratspeak-api --test wire_contract`.
- `python3 tools/check-wire-contract.py --base <commit>` fails a breaking
  change that keeps the API version. New commands and events, new optional
  arguments, new reply fields and new argument values are additions;
  anything an existing app could trip over is breaking.

Inbox-node replies keep `stamp_cost` (whole work units, rounded up) and
`transfer_limit_kb` (whole decimal kilobytes, rounded down). Nodes heard on
the network also supply `advertised_stamp_cost` and `advertised_transfer_limit_kb`
with the exact announced values. The host applies the exact limit to a send.
The hosted inbox's and inbound message costs follow the same rule: the integer
fields round up, and `*_exact` fields carry the decimal on the 1/256 grid,
winning over the integer when an app sends both.

## Compatibility checks

The `api/` directory contains the evidence used by CI:

- `stability.json` records package tiers, compatibility baselines, and snapshot
  hashes; and
- `snapshots/` records the explicit all-feature Apple ARM64 Rust API plus the
  manifest, feature, dependency, target, and MSRV contract.

These checks prevent accidental cross-crate breakage and unexpected surface
growth. They do not replace review of Tauri command names and payloads,
database migrations, persisted files, JNI symbols, web events, platform
lifecycle behavior, or protocol wire behavior. Those remain separate product
contracts.

The snapshot also omits auto-derived, auto-trait, and blanket implementations,
so it is not by itself a complete SemVer verdict. Run the checks with:

```sh
python3 tools/check-api-baseline.py
python3 tools/check-api-manifest.py
python3 tools/check-api-compatibility.py
```

After reviewing an API change, run
`python3 tools/check-api-baseline.py --update` and commit the source and snapshot
changes together. CI compares snapshots with the current source; compatibility
checks retain the historical baseline.

Removals are accepted only for packages explicitly classified as application-internal
and governed by a reviewed snapshot; reusable/public packages remain closed to
removals. A package added after the compatibility floor is compared against an
empty API.
