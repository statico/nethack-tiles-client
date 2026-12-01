#!/usr/bin/env node
/**
 * Starts a release. The Release workflow on GitHub does the rest: it builds
 * macOS, Windows and Linux, makes the version-bump commit, tags it, publishes
 * the release with notes, and updates the Homebrew tap.
 *
 *   pnpm run release              # 0.2.0 -> 0.2.1
 *   pnpm run release -- minor     # 0.2.0 -> 0.3.0
 *   pnpm run release -- 1.0.0     # exactly that
 *   pnpm run release -- --dry-run # say what would happen, start nothing
 *
 * The workflow builds origin/main, so this checks first that it is the commit
 * in front of you.
 */

import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { cargoVersion, nextVersion } from "./version.mjs";

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));

try {
  main();
} catch (e) {
  // A stack trace from a version-string typo helps nobody.
  fail(e instanceof Error ? e.message : String(e));
}

function main() {
  const argv = process.argv.slice(2);
  const dryRun = argv.includes("--dry-run");
  const bump = argv.find((a) => !a.startsWith("--")) ?? "patch";

  const current = cargoVersion(readFileSync(join(ROOT, "Cargo.toml"), "utf8"));
  const version = nextVersion(current, bump);
  const tag = `v${version}`;

  if (git(["rev-parse", "--abbrev-ref", "HEAD"]).trim() !== "main") fail("releases come from main");
  if (git(["status", "--porcelain"]).trim()) fail("the working tree has uncommitted changes");
  git(["fetch", "--quiet", "--tags", "origin", "main"]);
  if (git(["tag", "--list", tag]).trim()) fail(`${tag} already exists`);
  if (git(["rev-parse", "HEAD"]).trim() !== git(["rev-parse", "origin/main"]).trim()) {
    fail("HEAD and origin/main differ. Push or pull first.");
  }

  console.log(`${current} -> ${version}`);
  if (dryRun) {
    console.log("dry run: the workflow was not started");
    return;
  }
  execFileSync("gh", ["workflow", "run", "release.yml", "-f", `version=${version}`], {
    cwd: ROOT,
    stdio: "inherit",
  });
  console.log("Started. Follow it with: gh run watch $(gh run list --workflow release.yml -L1 --json databaseId -q '.[0].databaseId')");
}

/**
 * @param {string[]} args
 * @returns {string}
 */
function git(args) {
  return execFileSync("git", args, { cwd: ROOT, encoding: "utf8" });
}

/** @param {string} message */
function fail(message) {
  console.error(`release: ${message}`);
  process.exit(1);
}
