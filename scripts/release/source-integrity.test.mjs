import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  componentCargoRequirement,
  generateBom,
  githubOutputs,
  loadDependencySet,
  releaseNotesFromChangelog,
  validateDependencySet,
  verifyImmutableActions,
  verifyLocalComponents,
  verifyProductSurfaces,
  verifyPublishedComponents,
  verifyReleaseRef,
  withTemporaryDirectory,
} from "./source-integrity.mjs";

test("published notes retain the current release's headings and complete wording", () => {
  const body = "### Fixed and improved\n\n- Fixed a transfer error.\n  Preserved a useful continuation.\n\n### Known issue\n\n- A receiver limitation remains.";
  const changelog = `# Changelog\n\n## [Unreleased]\n\n## [1.0.33] - 2026-09-24\n\n${body}\n\n## [1.0.32]\n\n- Historical copy.\n`;
  assert.equal(releaseNotesFromChangelog(changelog, "1.0.33"), `## v1.0.33\n\n${body}\n`);
  assert.throws(() => releaseNotesFromChangelog(changelog, "1.0.34"), /missing/);
});

test("published notes may open with one plain paragraph", () => {
  const body = "Read this first.\n\n### Added\n\n- A feature.";
  assert.equal(releaseNotesFromChangelog(`## [2.0.0]\n\n${body}\n`, "2.0.0"), `## v2.0.0\n\n${body}\n`);
  for (const lead of ["- A list item.", "One.\n\nTwo.", "#### A heading"]) {
    assert.throws(() => releaseNotesFromChangelog(`## [2.0.0]\n\n${lead}\n\n### Added\n\n- A feature.\n`, "2.0.0"));
  }
});

test("published notes reject flat lists and drift from the documented section order", () => {
  for (const body of [
    "- A flat list.",
    "### Fixed\n\n- Wrong heading.",
    "### Known issue\n\n- A limitation.\n\n### Added\n\n- A feature.",
    "### Added\n\n- A feature.\n\n### Added\n\n- A duplicate section.",
    "### Known issue\n\n- One.\n\n### Known issues\n\n- Two.",
  ]) {
    assert.throws(() => releaseNotesFromChangelog(`## [1.0.33]\n\n${body}\n`, "1.0.33"));
  }
});

test("core compatibility is restricted to the reviewed patch line", () => {
  assert.equal(componentCargoRequirement({ id: "rsreticulum", version: "1.3.0" }), "~1.3.0");
  assert.equal(componentCargoRequirement({ id: "rsreticulum", version: "1.4.0" }), "~1.4.0");
  assert.equal(componentCargoRequirement({ id: "rslxmf", version: "1.4.0" }), "~1.4.0");
  assert.equal(componentCargoRequirement({ id: "rslxst", version: "0.3.0" }), "0.3.0");
});

test("dependency-set schema rejects source and platform identity drift", () => {
  const set = loadDependencySet();
  const invalidCommit = structuredClone(set);
  invalidCommit.components[0].commit = "main";
  assert.throws(() => validateDependencySet(invalidCommit), /40-character commit SHA/);

  const splitBuildSequence = structuredClone(set);
  splitBuildSequence.product.platformBuilds.iosBundleVersion = String(
    splitBuildSequence.product.platformBuilds.androidVersionCode + 1,
  );
  assert.throws(
    () => validateDependencySet(splitBuildSequence),
    /share one monotonic build sequence/,
  );

  const mismatchedDisplay = structuredClone(set);
  mismatchedDisplay.product.displayVersion = "1.0.260a";
  assert.throws(() => validateDependencySet(mismatchedDisplay), /exact marketingVersion/);

  const predecessor = (displayVersion, build) => ({
    displayVersion,
    tag: `v${displayVersion}`,
    commit: "aaa7f176f0de62b497aea503cdff8022ea515218",
    androidVersionCode: build,
    iosBundleVersion: `${build}`,
  });
  const builds = set.product.platformBuilds.androidVersionCode;

  const stablePromotion = structuredClone(set);
  stablePromotion.product.predecessor = predecessor(`${stablePromotion.product.marketingVersion}a`, builds - 1);
  stablePromotion.product.displayVersion = stablePromotion.product.marketingVersion;
  assert.doesNotThrow(() => validateDependencySet(stablePromotion));

  const letteredDisplay = structuredClone(set);
  letteredDisplay.product.displayVersion = `${letteredDisplay.product.marketingVersion}a`;
  assert.doesNotThrow(() => validateDependencySet(letteredDisplay));

  const reusedBuild = structuredClone(set);
  reusedBuild.product.predecessor = predecessor("0.0.9", 1000041);
  reusedBuild.product.platformBuilds.androidVersionCode = 1000040;
  reusedBuild.product.platformBuilds.iosBundleVersion = "1000040";
  assert.throws(() => validateDependencySet(reusedBuild), /must exceed the recorded predecessor/);

  const remappedRepository = structuredClone(set);
  remappedRepository.components[0].repository = "https://example.invalid/rsReticulum.git";
  assert.throws(() => validateDependencySet(remappedRepository), /reviewed mapping/);

  const unsupportedAndroidAbi = structuredClone(set);
  unsupportedAndroidAbi.product.androidArtifactTargets.push("i686");
  assert.throws(() => validateDependencySet(unsupportedAndroidAbi), /i686 is unsupported/);

  // The first release has no predecessor; later ones must build past it. A
  // sibling is its exact commit; the retired integration-tag alias is refused.
  assert.doesNotThrow(() => validateDependencySet(set));
  const firstRelease = structuredClone(set);
  firstRelease.product.predecessor = null;
  assert.doesNotThrow(() => validateDependencySet(firstRelease));
  if (set.product.predecessor !== null) {
    const reusedBuild = structuredClone(set);
    reusedBuild.product.platformBuilds = {
      androidVersionCode: set.product.predecessor.androidVersionCode,
      iosBundleVersion: set.product.predecessor.iosBundleVersion,
    };
    assert.throws(() => validateDependencySet(reusedBuild), /must exceed the recorded predecessor/);
  }
  const tagged = structuredClone(set);
  tagged.components[0].integrationTag = `ratspeak-core-v${set.product.displayVersion}`;
  assert.throws(() => validateDependencySet(tagged), /unexpected component field integrationTag/);
});

test("immutable-action guard scans named and anonymous workflow steps", () => {
  const sha = "fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09";
  assert.doesNotThrow(() =>
    verifyImmutableActions("valid.yml", `steps:\n  - uses: actions/checkout@${sha}\n  - name: Local\n    uses: ./actions/local\n`),
  );
  assert.throws(
    () => verifyImmutableActions("mutable.yml", "steps:\n  - uses: actions/checkout@v5\n"),
    /full immutable commit SHA/,
  );
  assert.throws(
    () => verifyImmutableActions("named.yml", "steps:\n  - name: Mutable\n    uses: actions/checkout@v5\n"),
    /full immutable commit SHA/,
  );
});

test("dependency set aligns product and exact local component sources", () => {
  const set = loadDependencySet();
  verifyProductSurfaces(set);
  verifyLocalComponents(set);
});

test("GitHub outputs contain exact commits", () => {
  const set = loadDependencySet();
  const output = githubOutputs(set);
  for (const component of set.components) {
    assert.match(output, new RegExp(`^${component.id}_ref=${component.commit}$`, "m"));
  }
  assert.match(output, /^rust_toolchain=\d+\.\d+\.\d+$/m);
  assert.match(output, /^node_version=\d+\.\d+\.\d+$/m);
  assert.match(output, /^tauri_cli=\d+\.\d+\.\d+$/m);
});

test("publishing requires the exact annotated display-version tag", () => {
  const set = loadDependencySet();
  assert.throws(() => verifyReleaseRef(set, "main"), /Ratspeak release ref/);
  assert.throws(() => verifyReleaseRef(set, "v0.0.0"), /Ratspeak release ref/);
});

test("a release requires each sibling pin to be its annotated v<version> tag", () => {
  withTemporaryDirectory((directory) => {
    const run = (...args) => execFileSync("git", args, { cwd: directory, encoding: "utf8" }).trim();
    run("init", "-q");
    run("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "one");
    const tagged = run("rev-parse", "HEAD");
    run("-c", "user.name=t", "-c", "user.email=t@example.com", "tag", "-a", "v1.2.3", "-m", "v1.2.3");
    run("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "two");
    const untagged = run("rev-parse", "HEAD");
    run("tag", "v1.2.4");
    const set = (commit, version) => ({
      components: [{ name: "rsReticulum", path: directory, commit, version }],
    });
    verifyPublishedComponents(set(tagged, "1.2.3"));
    assert.throws(() => verifyPublishedComponents(set(untagged, "1.2.3")), /is not its v1\.2\.3 release/);
    assert.throws(() => verifyPublishedComponents(set(untagged, "1.2.4")), /must be an annotated tag/);
    assert.throws(() => verifyPublishedComponents(set(tagged, "9.9.9")), /v9\.9\.9 is not published/);
  });
});

test("source BOM is deterministic and records every lockfile hash", () => {
  const set = loadDependencySet();
  assert.throws(
    () => generateBom(set, "v0.0.0", { requireClean: false }),
    /Ratspeak release ref/,
  );
  const first = generateBom(set, null, { requireClean: false });
  const second = generateBom(set, null, { requireClean: false });
  assert.deepEqual(first, second);
  assert.ok(
    first.product.ref === null || first.product.ref === `v${set.product.displayVersion}`,
    `unexpected exact product tag ${first.product.ref}`,
  );
  assert.deepEqual(Object.keys(first.lockfiles), ["Cargo.lock", "src-tauri/Cargo.lock", "crates/ratspeak-shell/Cargo.lock"]);
  for (const hash of Object.values(first.lockfiles)) assert.match(hash, /^[0-9a-f]{64}$/);
  assert.deepEqual(first.product.androidArtifactTargets, ["aarch64", "armv7", "x86_64"]);
  for (const component of first.components) assert.equal("integrationTag" in component, false);
  assert.deepEqual(first.toolchains.declared, set.toolchains);
  assert.match(first.toolchains.observed.rustc, /^rustc \d+\.\d+\.\d+/);
  assert.match(first.toolchains.observed.cargo, /^cargo \d+\.\d+\.\d+/);
  assert.match(first.toolchains.observed.node, /^v\d+\.\d+\.\d+/);
  assert.ok(
    first.toolchains.observed.tauriCli === null ||
      /^tauri-cli \d+\.\d+\.\d+/.test(first.toolchains.observed.tauriCli),
    `unexpected observed Tauri CLI ${first.toolchains.observed.tauriCli}`,
  );

  withTemporaryDirectory((directory) => {
    const path = join(directory, "bom.json");
    const serialized = `${JSON.stringify(first, null, 2)}\n`;
    writeFileSync(path, serialized);
    assert.equal(readFileSync(path, "utf8"), serialized);
  });
});
