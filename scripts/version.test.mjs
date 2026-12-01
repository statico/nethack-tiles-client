import { readFileSync } from "node:fs";

import { describe, expect, test } from "vitest";

import {
  cargoVersion,
  nextVersion,
  versionedFiles,
  withCargoVersion,
  withJsonVersion,
  withLockVersion,
  withTomlString,
} from "./version.mjs";

describe("nextVersion", () => {
  test("a dot release bumps the last number", () => {
    expect(nextVersion("0.1.0", "patch")).toBe("0.1.1");
    expect(nextVersion("0.1.9", "patch")).toBe("0.1.10");
  });

  test("a minor release resets the patch", () => {
    expect(nextVersion("0.1.7", "minor")).toBe("0.2.0");
  });

  test("a major release resets everything below it", () => {
    expect(nextVersion("0.2.3", "major")).toBe("1.0.0");
  });

  test("an explicit version is taken as given", () => {
    expect(nextVersion("0.1.0", "2.5.1")).toBe("2.5.1");
  });

  test("a version that is not three numbers is refused", () => {
    expect(() => nextVersion("0.1.0", "2.5")).toThrow(/2\.5/);
    expect(() => nextVersion("0.1.0", "v2.5.1")).toThrow(/v2\.5\.1/);
    expect(() => nextVersion("0.1", "patch")).toThrow(/0\.1/);
  });

  test("a prerelease suffix is refused rather than silently dropped", () => {
    // Cargo accepts them, but the tap cask and the tag naming
    // here assume plain X.Y.Z. Fail loudly instead of shipping a broken cask.
    expect(() => nextVersion("0.1.0", "1.0.0-beta.1")).toThrow(/beta/);
  });
});

describe("withJsonVersion", () => {
  test("rewrites the top-level version", () => {
    const before = JSON.stringify({ name: "x", version: "0.1.0" }, null, 2) + "\n";
    expect(JSON.parse(withJsonVersion(before, "0.2.0")).version).toBe("0.2.0");
  });

  test("leaves dependency versions alone", () => {
    const before =
      JSON.stringify(
        { version: "0.1.0", dependencies: { vitest: "0.1.0" } },
        null,
        2,
      ) + "\n";
    expect(JSON.parse(withJsonVersion(before, "9.9.9")).dependencies.vitest).toBe(
      "0.1.0",
    );
  });

  test("ends with a newline, the way these files are written", () => {
    const before = JSON.stringify({ version: "0.1.0" }, null, 2) + "\n";
    expect(withJsonVersion(before, "0.2.0").endsWith("}\n")).toBe(true);
  });
});

describe("withCargoVersion", () => {
  const manifest = `[package]
name = "nethack-tiles-client"
version = "0.1.0"
edition = "2021"

[dependencies]
tokio = { version = "1", features = ["full"] }
image = "0.25.10"

[target.'cfg(unix)'.dependencies]
libc = "0.2"
`;

  test("rewrites the package version", () => {
    expect(withCargoVersion(manifest, "0.2.0")).toContain('version = "0.2.0"');
  });

  test("leaves dependency versions alone", () => {
    const after = withCargoVersion(manifest, "0.2.0");
    expect(after).toContain('image = "0.25.10"');
    expect(after).toContain('tokio = { version = "1", features = ["full"] }');
    expect(after).toContain('libc = "0.2"');
  });

  test("refuses a manifest with no package version to rewrite", () => {
    expect(() => withCargoVersion("[dependencies]\nlibc = \"0.2\"\n", "0.2.0")).toThrow(
      /\[package\]/,
    );
  });
});

describe("withLockVersion", () => {
  const lock = `[[package]]
name = "libc"
version = "0.2.180"

[[package]]
name = "nethack-tiles-client"
version = "0.1.0"
dependencies = [
 "base64 0.23.0",
]

[[package]]
name = "serde"
version = "1.0.230"
`;

  test("rewrites only the named package", () => {
    const after = withLockVersion(lock, "nethack-tiles-client", "0.2.0");
    expect(after).toContain('name = "nethack-tiles-client"\nversion = "0.2.0"');
    expect(after).toContain('name = "libc"\nversion = "0.2.180"');
    expect(after).toContain('name = "serde"\nversion = "1.0.230"');
  });

  test("keeps the rest of the package entry", () => {
    expect(withLockVersion(lock, "nethack-tiles-client", "0.2.0")).toContain(
      'dependencies = [\n "base64 0.23.0",\n]',
    );
  });

  test("refuses a lockfile that does not mention the package", () => {
    expect(() => withLockVersion(lock, "not-here", "0.2.0")).toThrow(/not-here/);
  });
});

describe("cargoVersion", () => {
  test("reads the package version, not a dependency's", () => {
    const manifest = '[package]\nname = "x"\nversion = "0.3.1"\n\n[dependencies]\nfoo = { version = "9" }\n';
    expect(cargoVersion(manifest)).toBe("0.3.1");
  });

  test("refuses a manifest with no package version", () => {
    expect(() => cargoVersion('[dependencies]\nlibc = "0.2"\n')).toThrow(/\[package\]/);
    expect(() => cargoVersion('[package]\nname = "x"\n')).toThrow(/version/);
  });
});

describe("withTomlString", () => {
  const config = `product-name = "App"
version = "0.1.0"
binaries-dir = "target/release"

[macos]
minimum-system-version = "11.0"

[deb]
depends = ["x"]
`;

  test("rewrites a top-level key and nothing in the tables", () => {
    const after = withTomlString(config, null, "version", "0.2.0");
    expect(after).toContain('version = "0.2.0"');
    expect(after).toContain('minimum-system-version = "11.0"');
  });

  test("adds a key to a table that does not have it", () => {
    // The signing identity is added this way at release time, and it has to
    // land in [macos], not in the next table down.
    const after = withTomlString(config, "[macos]", "signing-identity", "Developer ID");
    expect(after).toContain('[macos]\nsigning-identity = "Developer ID"\nminimum-system-version');
    expect(after.indexOf("signing-identity")).toBeLessThan(after.indexOf("[deb]"));
  });

  test("adds a top-level key above the first table", () => {
    const after = withTomlString("[macos]\n", null, "out-dir", "/tmp/out");
    expect(after).toBe('out-dir = "/tmp/out"\n[macos]\n');
  });

  test("quotes a value that needs it", () => {
    const after = withTomlString(config, null, "binaries-dir", 'C:\\a "b"');
    expect(after).toContain('binaries-dir = "C:\\\\a \\"b\\""');
  });

  test("refuses a table that is not there", () => {
    expect(() => withTomlString(config, "[nsis]", "x", "y")).toThrow(/\[nsis\]/);
  });
});

describe("the files a release bumps", () => {
  test("agree on the version", () => {
    // A config file gets no version from Cargo, so the packager names its
    // output from what Packager.toml says. A drift ships a mislabelled .dmg.
    const root = new URL("../", import.meta.url);
    const cargo = cargoVersion(readFileSync(new URL("Cargo.toml", root), "utf8"));
    const packager = readFileSync(new URL("Packager.toml", root), "utf8");
    expect(packager).toContain(`\nversion = "${cargo}"\n`);
  });
});

describe("versionedFiles", () => {
  test("writes the version into all four files", () => {
    // CI builds from main with the new version written into the checkout, and
    // the publish job commits these same four files. A file left out would
    // ship a build whose name and contents disagree.
    const read = (file) => readFileSync(new URL(`../${file}`, import.meta.url), "utf8");
    const files = versionedFiles(read, "9.8.7");
    expect(Object.keys(files).sort()).toEqual(
      ["Cargo.lock", "Cargo.toml", "Packager.toml", "package.json"],
    );
    expect(cargoVersion(files["Cargo.toml"])).toBe("9.8.7");
    expect(JSON.parse(files["package.json"]).version).toBe("9.8.7");
    expect(files["Packager.toml"]).toContain('\nversion = "9.8.7"\n');
    expect(files["Cargo.lock"]).toContain('name = "nethack-tiles-client"\nversion = "9.8.7"');
  });
});
