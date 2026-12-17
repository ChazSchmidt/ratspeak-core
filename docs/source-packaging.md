# Packaging an exact Ratspeak Core release

Ratspeak Core builds from five repositories side by side: ratspeak-core and the
four siblings rsReticulum, rsLXMF, rsLXST, and lrgp-rs. The
`release/dependency-set.json` committed at the **product release tag** (`v1.0.0`)
names the exact commit of every sibling. Sibling repositories carry no release
tags for Ratspeak Core; the commits in that file are their only identity.

| Manifest field | Packaging meaning |
| --- | --- |
| `components[].commit` | Exact, lowercase, 40-character Git commit to fetch. |
| `components[].version` | Cargo package version metadata; it is **not** a source revision or a tag selector. |
| `components[].repository` and `path` | Reviewed upstream repository and required sibling location. |
| `toolchains` | Toolchain versions used to qualify the release. |

A sibling's package version can match one of its own standalone tags while the
release needs a later commit with newer APIs. Never choose a sibling's latest tag,
branch tip, or nearest commit by date: use the pinned commit.

## The source archive

Every GitHub release carries one source archive and its pin file next to the
binaries, with their hashes in `checksums-source.txt`:

- `RatspeakCore-v1.0.0-source.tar.gz`
- `RatspeakCore-v1.0.0-dependency-set.json`

The archive holds everything a build needs, without Git or network access:

```text
RatspeakCore-v1.0.0-source/
  .cargo/config.toml      source replacement: crates.io comes from vendor/
  dependency-set.json     the pin file the archive was made from
  ratspeak-core/          the product at the release tag
  rsReticulum/            each sibling at its pinned commit
  rsLXMF/
  rsLXST/
  lrgp-rs/
  vendor/                 cargo vendor output for every Ratspeak Core workspace
```

`vendor/` covers the three Cargo workspaces, each with its own committed lockfile:
`ratspeak-core/Cargo.lock` for the host (`ratspeakd`, `ratspeakctl`) and the API
crates, `ratspeak-core/src-tauri/Cargo.lock` for the app, and
`ratspeak-core/crates/ratspeak-shell/Cargo.lock` for the shared shell. Entries are
sorted and owned by 0:0 with fixed modes and one timestamp (the product commit's),
so the same inputs give the same bytes.

To build:

```sh
sha256sum --strict -c checksums-source.txt
tar -xzf RatspeakCore-v1.0.0-source.tar.gz
cd RatspeakCore-v1.0.0-source/ratspeak-core
cargo build --offline --locked --release -p ratspeak-host   # ratspeakd and ratspeakctl
cd src-tauri && cargo tauri build -- --offline --locked     # the app
```

Build each part from its own workspace with `--locked`; do not substitute one
lockfile for another or regenerate them while packaging. Platform prerequisites are
in the [build guide](https://docs.ratspeak.org/docs/reference/building-from-source).
The archive establishes the release's sources; it does not replace platform
libraries, a platform build, device tests, or distribution packaging checks.

The release workflow makes the archive with
`node scripts/release/build-source-archive.mjs --output DIR [--ref REF] [--label vX.Y.Z]`,
from the product at `REF` and sibling checkouts beside it at their pinned commits
(`git archive` of each; the script refuses a missing commit or a version that does
not match the pin file). `cargo vendor` downloads the locked crates.

## Reconstructing Git checkouts

To work from Git instead, the Node.js helper fetches an annotated Ratspeak Core
release tag, reads its dependency set, and fetches each sibling by its pinned
commit:

```sh
node scripts/release/checkout-release-source.mjs \
  --tag v1.0.0 --destination ../ratspeak-core-v1.0.0-source --plan

node scripts/release/checkout-release-source.mjs \
  --tag v1.0.0 --destination ../ratspeak-core-v1.0.0-source
```

The destination's parent directory must already exist; the layout matches the
archive without `vendor/`. The JSON result names each pin `fetchCommit`. Plan mode
fetches only the product release tag (and its predecessor, when it has one),
reports the pins, and leaves the destination unchanged; `componentCommitsVerified`
stays `false` until a full checkout. Use `--checkout /path/to/ratspeak-core`
instead of `--tag` to start from a clean product checkout at its exact release tag,
and `--local-sources DIR` to fetch from local repositories named as above. These
checks establish consistency, not a signature or a mirror's provenance.

The helper never builds, resets, cleans, or pushes. Existing destination checkouts
are reused only when their commits and worktrees already match; modified,
untracked, or ignored files, unrelated entries, wrong revisions, and symlinked
targets are refused. The product keeps its full history for the API-baseline
ancestry checks; sibling fetches are shallow. In the completed tree,
`node ratspeak-core/scripts/release/source-integrity.mjs verify-local` checks the
siblings against the pins.

## Nix packaging

Either fetch the source archive with its published hash and build offline from
it, or keep the product source immutable and derive each sibling fetch from the
pin file's `commit`, each with its Nix fixed-output hash:

```nix
let
  # coreSrc is the already pinned source for the selected Ratspeak Core release.
  dependencySet = builtins.fromJSON
    (builtins.readFile "${coreSrc}/release/dependency-set.json");
  componentSources = builtins.listToAttrs (map (component: {
    name = component.id;
    value = fetchgit {
      url = component.repository;
      rev = component.commit;
      hash = componentHashes.${component.id};
    };
  }) dependencySet.components);
in
  # Assemble the sibling layout above: build the host from ratspeak-core
  # (cargoLock.lockFile = "${coreSrc}/Cargo.lock") or the app from
  # ratspeak-core/src-tauri (cargoLock.lockFile = "${coreSrc}/src-tauri/Cargo.lock").
  ...
```

An updater reads the pin file of each new release and updates the commits and
their hashes together. Do not derive `rev = "v${component.version}"` or select
revisions by date. GitHub's automatic source archive contains only ratspeak-core;
use the release's source archive or the four sibling fetches.
