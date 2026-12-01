#!/usr/bin/env node
/**
 * The last step of the release workflow. The builds are done, and their files
 * are in `dist/`. This makes the version-bump commit, tags it, creates the
 * release with notes from the commits since the last tag, and moves `main` to
 * the bump.
 *
 *   node scripts/publish.mjs 0.2.1             # in CI, after the builds
 *   node scripts/publish.mjs 0.2.1 --dry-run   # print the notes, change nothing
 *   node scripts/publish.mjs --write 0.2.1     # write the version into the checkout
 *
 * The commit is made through the GitHub API, not `git commit`. GitHub signs
 * the commits its API makes, so the bump shows Verified like the rest of main.
 *
 * Nothing is public until the tag exists, and the tag is made after the
 * checks. A failed run before that leaves the repository as it was.
 */

import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { versionedFiles } from "./version.mjs";

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));

const REPO = "https://github.com/statico/nethack-tiles-client";

/** Where the workflow puts the files the build jobs made. */
const DIST = join(ROOT, "dist");

/** Version-bump commits. They say nothing about what changed. */
const VERSION_BUMP = /^Release v?\d+\.\d+\.\d+$/;

/** Git's own merge subject. It names a branch, not a change. */
const DEFAULT_MERGE = /^Merge branch '/;

/**
 * Walk older tags (newest first) until a range contains a real change.
 *
 * Failed `ship` retries leave extra local tags whose only commit is
 * `Release v…`. Using the adjacent tag then makes the notes say "First
 * release." even when the last published tag had real work.
 *
 * @param {string[]} tagsNewestFirst
 * @param {(prev: string) => string[]} subjectsFrom
 * @returns {string | null}
 */
export function tagBeforeChanges(tagsNewestFirst, subjectsFrom) {
  for (const prev of tagsNewestFirst) {
    const changes = subjectsFrom(prev).some((s) => {
      const line = s.split("\n")[0].trim();
      return line && !VERSION_BUMP.test(line);
    });
    if (changes) return prev;
  }
  return null;
}

/**
 * The release notes for a tag.
 *
 * @param {string[]} commits subjects since the previous tag, newest first
 * @param {{tag: string, previous: string | null, repo: string}} about
 * @returns {string}
 */
export function releaseNotes(commits, { tag, previous, repo }) {
  const changes = commits
    .map((c) => c.split("\n")[0].trim())
    .filter((c) => c && !VERSION_BUMP.test(c) && !DEFAULT_MERGE.test(c));

  const lines = ["## Changes", ""];
  lines.push(...(changes.length ? changes.map((c) => `- ${c}`) : ["- First release."]));
  lines.push(
    "",
    "## Installing",
    "",
    "```sh",
    "brew install --cask statico/tap/nethack-tiles-client",
    "```",
    "",
    "Or take the build for your platform below. The macOS `.dmg` is signed and",
    "notarised, so it opens like any other app. The Windows `.msi` is unsigned,",
    'so SmartScreen asks for "More info > Run anyway" on the first launch.',
  );
  if (previous) {
    lines.push("", `**Full changelog**: ${repo}/compare/${previous}...${tag}`);
  }
  return lines.join("\n");
}

/**
 * Whether the builds include every platform.
 *
 * Each build job fails on its own if it makes nothing, but a renamed output
 * would still pass it. Publishing starts the tap job, which reads the .dmg,
 * so a release without one would leave the tap behind.
 *
 * @param {string[]} assets
 * @returns {boolean}
 */
export function platformAssetsReady(assets) {
  const has = (suffix) => assets.some((a) => a.endsWith(suffix));
  return has(".dmg") && has(".msi") && (has(".deb") || has(".AppImage"));
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  try {
    main();
  } catch (e) {
    fail(e instanceof Error ? e.message : String(e));
  }
}

function main() {
  const argv = process.argv.slice(2);
  const version = argv.find((a) => !a.startsWith("--"));
  if (!version || !/^\d+\.\d+\.\d+$/.test(version)) fail("usage: publish.mjs x.y.z");
  const files = versionedFiles((f) => readFileSync(join(ROOT, f), "utf8"), version);

  // The build jobs need the version in the checkout before they compile: the
  // binary reports it, and the packager names its files from it.
  if (argv.includes("--write")) {
    for (const [file, text] of Object.entries(files)) writeFileSync(join(ROOT, file), text);
    return;
  }

  const dryRun = argv.includes("--dry-run");
  const tag = `v${version}`;
  const head = git(["rev-parse", "HEAD"]).trim();

  if (git(["ls-remote", "--tags", "origin", `refs/tags/${tag}`]).trim()) fail(`${tag} already exists`);
  // The build takes long enough that main can move under it, and the last
  // step here moves main. Releasing the old commit would drop the new one.
  git(["fetch", "--quiet", "origin", "main"]);
  if (git(["rev-parse", "origin/main"]).trim() !== head) {
    fail("main moved during the build. Nothing was published. Release again.");
  }

  const tags = git(["tag", "--list", "v*", "--sort=-v:refname"]).trim().split("\n").filter(Boolean);
  const subjects = (range) => git(["log", range, "--pretty=%s"]).trim().split("\n").filter(Boolean);
  const previous = tagBeforeChanges(tags, (prev) => subjects(`${prev}..HEAD`));
  const notes = releaseNotes(subjects(previous ? `${previous}..HEAD` : "HEAD"), {
    tag,
    previous,
    repo: REPO,
  });

  if (dryRun) {
    console.log(`would release ${tag} from ${head.slice(0, 7)}\n\n${notes}`);
    return;
  }

  const assets = readdirSync(DIST).map((f) => join(DIST, f));
  if (!platformAssetsReady(assets)) fail(`dist/ is missing a platform:\n  ${assets.join("\n  ")}`);

  const tree = api("POST", "git/trees", {
    base_tree: git(["rev-parse", "HEAD^{tree}"]).trim(),
    tree: Object.entries(files).map(([path, content]) => ({ path, mode: "100644", type: "blob", content })),
  }).sha;
  const commit = api("POST", "git/commits", { message: `Release ${tag}`, tree, parents: [head] }).sha;
  api("POST", "git/refs", { ref: `refs/tags/${tag}`, sha: commit });

  const notesPath = join(ROOT, ".release-notes.md");
  writeFileSync(notesPath, notes);
  gh(["release", "create", tag, ...assets, "--title", `NetHack Tiles Client ${tag}`,
    "--notes-file", notesPath, "--latest"]);

  // Not forced: if main moved in the last minute, this fails rather than
  // dropping a commit. The release is out either way; pull and carry on.
  api("PATCH", "git/refs/heads/main", { sha: commit });
  console.log(`${tag} is out: ${REPO}/releases/tag/${tag}`);
}

/**
 * @param {string} method
 * @param {string} path under repos/{owner}/{repo}/
 * @param {object} body
 */
function api(method, path, body) {
  const out = execFileSync("gh", ["api", "-X", method, `repos/{owner}/{repo}/${path}`, "--input", "-"], {
    cwd: ROOT,
    input: JSON.stringify(body),
    encoding: "utf8",
  });
  return JSON.parse(out);
}

/** @param {string[]} args */
function gh(args) {
  execFileSync("gh", args, { cwd: ROOT, stdio: "inherit" });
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
  console.error(`publish: ${message}`);
  process.exit(1);
}
