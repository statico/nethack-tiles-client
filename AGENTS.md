# Contributor and agent guide

This file tells a new contributor how this project works. It applies to people
and to AI agents. `CLAUDE.md` is a symlink to this file.

Write in Simplified Technical English (ASD-STE100). Keep sentences short. Use
one word for one meaning.

## What the app does

The app plays NetHack on public servers and shows graphical tiles. It connects
over SSH. The servers send tile numbers in `vt_tiledata` escape codes. The app
reads those codes and draws 16x16 tiles over the map.

The game runs on the server. Scores, dumplogs, and ttyrecs stay correct.

The app can also run a local NetHack in a pseudo-terminal.

## Stack

- Rust only. The crate is at the repository root.
- Window and controls: Rune (github.com/anomalyco/rune), a native Rust UI.
- Terminal: `alacritty_terminal`, with a tile layer drawn over the text.
- Packages: cargo-packager. The settings are in `Packager.toml`.
- Release scripts: Node, in `scripts/`. pnpm installs only vitest for their
  tests.

## Layout

| Path | Contents |
|---|---|
| `src/ui/` | The Rune window. `terminal_view.rs` draws the terminal and the tile layer. `model.rs` holds the view logic without Rune. |
| `src/controller.rs` | The interface between the UI and the backend. |
| `src/term/` | The terminal: stream decoding, the emulator, keys, and the size. |
| `src/overlay/` | Which cells show a tile, and the draw operations for them. |
| `src/statelog/` | The LLM state log. `snapshot.rs` makes the text. `mod.rs` writes only known filenames. |
| `src/session.rs` | The transport interface. SSH and local play share it. |
| `src/ssh.rs` | The SSH transport. |
| `src/local.rs` | Local play in a pseudo-terminal. Unix only. |
| `src/demux.rs` | Splits `vt_tiledata` escape codes out of the terminal stream. |
| `src/glyph.rs` | Decodes tile numbers and glyph flags. |
| `src/tileset.rs` | Tile sheet geometry and manifests. |
| `src/autologin.rs` | The dgamelaunch login state machine. |
| `src/update.rs` | Asks GitHub for the latest release, with `curl`, for the update banner. |
| `src/profiles.rs` | Profile storage. Passwords go to the keychain. |
| `examples/` | Developer tools. `tiles2png` builds a tile sheet. `appicon` draws the icon. `capture` records server bytes. |
| `Packager.toml` | The cargo-packager settings. |
| `scripts/` | Release scripts. Tests live beside each file. |

Tests for the Rust code live in each file, and in `tests/`.

## Commands

The `pnpm run` commands call cargo. You can also run cargo directly.

```sh
pnpm install          # vitest, for the release script tests
pnpm run app          # run the app (cargo run)
pnpm run app:build    # build the release binary, then the packages
```

```sh
pnpm run test:all     # both test suites
pnpm test             # release script tests (vitest)
pnpm run test:backend # app tests (cargo test)
pnpm run check        # cargo check
pnpm run lint         # clippy, warnings are errors
```

The packages go to `target/release/packages`. `app:build` needs
cargo-packager: `cargo install cargo-packager --locked --version 0.11.8`.

`rust-toolchain.toml` pins Rust 1.99.1. Rune follows new Rust versions
closely, and a different compiler can fail to build it.

## How to work

Write the test first. Run it. See it fail. Then write the code. A test that
passes on the first run proves nothing.

Find the cause before you write a fix. A fix for a symptom hides the defect.

When a test needs to know what a server sends, capture the bytes. Do not
invent them.

Comments must give the reason for the code. The code shows what it does.

Do not put a personal account name in the code. Use `username`.

## Rules you must know

**Tiles need two lines in the server `.nethackrc` file.** The file must contain
`OPTIONS=vt_tiledata` and `OPTIONS=windowtype:tty`. Only the tty window port
sends tile codes. The curses port sends none.

**Tile numbers are positional.** A sheet from the wrong NetHack version draws
the wrong picture for almost every glyph.

**One server can run more than one NetHack version.** The Hardfought menu
offers 3.4.3, 3.6.7 and 5.0.0. The profile holds only what the player chose,
so the app reads the version from the startup banner. See `banner.rs`.

**An out-of-range tile number no longer proves a version mismatch.** The two
sheets overlap. Index 1469 is `unexplored` on 5.0 and `statue of thug` on
3.6.7. Both are in range. Only the banner gives the version.

**NetHack 5.0 sends a tile for a cell the hero has never seen.** The glyph
carries `MG_UNEXPL` (`0x0800`), and its tile is a solid black square that hides
everything below it. `MG_NOTHING` (`0x0400`) is the same. The overlay must draw
no tile for these two flags. If it draws them, a new level is black from edge to
edge. 3.6 has neither flag, and those bit positions mean other things there, so
decode them only for 5.0.

**The app decodes the stream, not the terminal emulator.** `IBMgraphics`
sends raw CP437: `0xCD` for a horizontal wall, `0xFA` for floor. Those are not
valid UTF-8. A terminal emulator drops such bytes, so the cell stays empty. The
map then vanishes when tiles are off, and every terrain cell reads back as a
space. `decode_stream` in `src/term/decode.rs` decodes UTF-8 where
the bytes are valid UTF-8 and CP437 everywhere else, so both kinds of server
work. It decodes each chunk on its own and holds nothing back: the demuxer
gives a glyph's character as an item of its own, so a held byte would strand a
wall until the next one came.

**Do not suppress a tile because its cell is blank.** It is tempting, because
NetHack draws `S_stone` as a space. But `S_stone` is one glyph doing two jobs:
the rock a corridor is cut through, which the player wants to see, and a square
nothing is known about. The two cannot be told apart, and players want the rock.
Suppress `unexplored` by its flag instead, which is exact. An undecoded byte
leaves a cell blank as well, so a blank cell says nothing about the glyph.

The cost is that the unseen middle of a room fills with rock. It is a known bug,
and the README says so. It is all but confined to one level type, so do not pay
much for it. A memory of the terrain last seen in each cell was tried and
reverted: it made the picture worse, and to keep a remembered tile alive it had
to rewrite the recorded character to a space, which put that tile beyond the
reach of `prune` and left `damage` as the only thing that could retire it.

**Hardfought needs a regional host.** Use `us.hardfought.org`, `eu.`, or `au.`.
The bare domain goes through a proxy that cannot accept SSH.

**Most local NetHack builds send no tiles.** `TTY_TILES_ESCCODES` is a
compile-time option. Packaged builds usually omit it. Such a build plays in
ASCII.

**A pseudo-terminal must have the close-on-exec flag.** If it does not, another
`fork` and `exec` inherits the file descriptor. The terminal then stays open
and the read never ends.

**Developer tools must stay in `examples/`.** The macOS bundler copies every
binary in the package into the app. A universal build merges only the main
binary. A second binary breaks `--target universal-apple-darwin`.

**A version published today does not install today.** `pnpm-workspace.yaml`
sets `minimumReleaseAge: 1440`. This blocks a package until it is one day old,
which is how most bad releases are found. To add a new package, wait, take the
version before it, or name it in `minimumReleaseAgeExclude`.

**A package cannot run install scripts unless `allowBuilds` names it.** Today
that list holds only `esbuild`. Its script unpacks a binary that Vite needs,
and vitest runs on Vite.

**Clippy treats warnings as errors.** An import that only a Unix build uses
must go inside the `#[cfg(unix)]` module. A module-level import breaks the
Windows build.

## Releases

When the user says "do a release", do these steps:

1. Make sure that `main` is clean and pushed.
2. Run `pnpm run release`. This is a patch release. Use `-- minor` or
   `-- x.y.z` if the user asks for a different version.
3. Watch the run until it ends: `gh run watch <id> --exit-status`.
4. Pull `main`. The workflow adds the version-bump commit to it.
5. Add the thanks to the notes (see below).
6. Tell the user the release URL, and the version that the Homebrew tap shows.

```sh
pnpm run release              # 0.2.0 -> 0.2.1
pnpm run release -- minor     # 0.2.0 -> 0.3.0
pnpm run release -- --dry-run # check, start nothing
```

`scripts/release.mjs` checks that you are on `main`, that the tree is clean,
that `HEAD` is `origin/main`, and that the tag is new. Then it starts the
Release workflow. The workflow builds `main` with the new version written into
the checkout, for macOS, Windows and Linux. When all three builds pass,
`scripts/publish.mjs` does these steps:

- It makes the version-bump commit through the GitHub API. GitHub signs that
  commit, so it shows Verified.
- It tags the commit.
- It publishes the release with all the files and notes from the commit
  subjects.
- It moves `main` to the commit.

The workflow then calls `tap.yml`, which updates the Homebrew cask.

A failed run changes nothing in the repository. Fix the cause, push, and run
the release again. If `main` moves during the build, the publish step stops.
Run the release again.

The macOS job signs with the Developer ID certificate and notarises with an App
Store Connect key. Both come from repository secrets: `APPLE_CERT_P12` (base64
of the `.p12`), `APPLE_CERT_PASSWORD`, `APPLE_API_KEY_P8` (the `.p8`, raw or
base64), `APPLE_API_KEY_ID` and `APPLE_API_ISSUER_ID`. The job runs
`scripts/release-macos.mjs --no-upload`. A Mac can run the same script to test
the macOS build. Its notary credentials come from `.env.release`, which git
ignores. Copy `.env.release.example` and fill it in.

The notes must thank the people who helped. After the release is published,
put a line at the top of the notes that names each bug reporter and each
contributor by GitHub handle, with their issue and pull request numbers. Use
`gh release edit`. Commit authors do not show who reported a bug, so look at
the issues that the commits close. Do not thank bots.

### Two things must both carry a notarisation ticket

The bundler notarises the `.app`. It then builds the `.dmg` around the app. The
disk image has no ticket at that point.

Homebrew does not see the problem. It downloads with curl, which sets no
quarantine flag, and copies out an app that has a ticket.

A browser sets the quarantine flag on the `.dmg`. The system then checks the
disk image, not the app inside it. An image without a ticket fails.

`scripts/release-macos.mjs` notarises both. It checks both with `spctl` before
it gives the build to the release. Version 0.1.1 shipped without an image ticket. Do not remove
these checks.
