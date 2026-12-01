/**
 * The version number lives in several files that have to agree, so the rewriting
 * of each one is a pure function with a test rather than a sed line in a
 * release script nobody can run twice.
 *
 * @see publish.mjs for the command that uses these.
 */

/** X.Y.Z and nothing else: no `v` prefix, no `-beta.1` suffix. */
const SEMVER = /^(\d+)\.(\d+)\.(\d+)$/;

/**
 * Works out the version a release is going to.
 *
 * `bump` is `major`, `minor`, `patch`, or the exact version to release.
 *
 * @param {string} current
 * @param {string} bump
 * @returns {string}
 */
export function nextVersion(current, bump) {
  const parts = SEMVER.exec(current);
  if (!parts) throw new Error(`the current version is not X.Y.Z: ${current}`);
  const [major, minor, patch] = parts.slice(1).map(Number);

  switch (bump) {
    case "major":
      return `${major + 1}.0.0`;
    case "minor":
      return `${major}.${minor + 1}.0`;
    case "patch":
      return `${major}.${minor}.${patch + 1}`;
    default:
      // Anything else is meant to be a literal version. Prereleases and `v`
      // prefixes are refused here rather than breaking the Homebrew cask,
      // which builds its download URL from a bare X.Y.Z.
      if (!SEMVER.test(bump)) {
        throw new Error(`not a bump keyword and not an X.Y.Z version: ${bump}`);
      }
      return bump;
  }
}

/**
 * Rewrites the top-level `version` of a JSON file.
 *
 * Used for `package.json`.
 *
 * @param {string} text
 * @param {string} version
 * @returns {string}
 */
export function withJsonVersion(text, version) {
  const doc = JSON.parse(text);
  doc.version = version;
  return `${JSON.stringify(doc, null, 2)}\n`;
}

/**
 * Rewrites the `version` of the `[package]` table in a Cargo manifest.
 *
 * Scoped to that one table so the dependency versions below it survive.
 *
 * @param {string} text
 * @param {string} version
 * @returns {string}
 */
export function withCargoVersion(text, version) {
  const [start, end] = tableRange(text, "[package]");
  const table = text.slice(start, end);
  const rewritten = table.replace(/^version = "[^"]*"$/m, `version = "${version}"`);
  if (rewritten === table) {
    throw new Error("no version to rewrite in the [package] table");
  }
  return text.slice(0, start) + rewritten + text.slice(end);
}

/**
 * Reads the version of the `[package]` table in a Cargo manifest.
 *
 * The release scripts read the current version from Cargo.toml, because the
 * app is the crate.
 *
 * @param {string} text
 * @returns {string}
 */
export function cargoVersion(text) {
  const [start, end] = tableRange(text, "[package]");
  const version = /^version = "([^"]*)"$/m.exec(text.slice(start, end))?.[1];
  if (!version) throw new Error("no version in the [package] table");
  return version;
}

/**
 * Sets a string key in one table of a TOML file, or at the top level when
 * `table` is null. The key is replaced if it is there and added if it is not.
 *
 * Used for the version in Packager.toml, and for the release copy of that
 * file, which gets the signing identity and the universal build paths.
 *
 * @param {string} text
 * @param {string | null} table a header such as `[macos]`
 * @param {string} key
 * @param {string} value
 * @returns {string}
 */
export function withTomlString(text, table, key, value) {
  const [start, end] = table ? tableRange(text, table) : [0, firstHeader(text)];
  const body = text.slice(start, end);
  // A JSON string is a valid TOML basic string: same quotes, same escapes.
  const line = `${key} = ${JSON.stringify(value)}`;
  const existing = new RegExp(`^${escapeRegExp(key)} = .*$`, "m");
  let rewritten;
  if (existing.test(body)) {
    rewritten = body.replace(existing, () => line);
  } else if (table) {
    const eol = body.indexOf("\n");
    rewritten =
      eol === -1
        ? `${body}\n${line}\n`
        : `${body.slice(0, eol + 1)}${line}\n${body.slice(eol + 1)}`;
  } else {
    rewritten = `${line}\n${body}`;
  }
  return text.slice(0, start) + rewritten + text.slice(end);
}

/**
 * Rewrites one package's version in a Cargo.lock.
 *
 * The lockfile records our own crate alongside every dependency, and cargo
 * rewrites the file on the next build if the two disagree — which would leave
 * a release commit that is dirty the moment it is checked out.
 *
 * @param {string} text
 * @param {string} name
 * @param {string} version
 * @returns {string}
 */
export function withLockVersion(text, name, version) {
  const entry = new RegExp(`(name = "${escapeRegExp(name)}"\\nversion = )"[^"]*"`);
  if (!entry.test(text)) {
    throw new Error(`no [[package]] entry named ${name}`);
  }
  return text.replace(entry, `$1"${version}"`);
}

/**
 * Locates a TOML table's body: from its header to the next header, or the end.
 *
 * @param {string} text
 * @param {string} header
 * @returns {[number, number]}
 */
function tableRange(text, header) {
  const start = text.indexOf(header);
  if (start === -1) throw new Error(`no ${header} table`);
  const next = text.indexOf("\n[", start + header.length);
  return [start, next === -1 ? text.length : next];
}

/**
 * Where the first table header starts, which is where the top-level keys end.
 *
 * @param {string} text
 * @returns {number}
 */
function firstHeader(text) {
  const at = text.search(/^\[/m);
  return at === -1 ? text.length : at;
}

/** @param {string} s */
function escapeRegExp(s) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** The crate name, as Cargo.lock files it. */
const CRATE = "nethack-tiles-client";

/**
 * Every file that records the version, rewritten to `version`.
 *
 * pnpm-lock.yaml is not here on purpose: it records dependencies, not this
 * package's own version, so a bump leaves it untouched.
 *
 * @param {(file: string) => string} read the current text of a file
 * @param {string} version
 * @returns {Record<string, string>} new text, by path from the repository root
 */
export function versionedFiles(read, version) {
  return {
    "package.json": withJsonVersion(read("package.json"), version),
    "Cargo.toml": withCargoVersion(read("Cargo.toml"), version),
    // The packager names every .dmg, .msi and .deb from this one.
    "Packager.toml": withTomlString(read("Packager.toml"), null, "version", version),
    "Cargo.lock": withLockVersion(read("Cargo.lock"), CRATE, version),
  };
}
