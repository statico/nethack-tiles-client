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

- Rust only. The crate is in `src-tauri/`. The name is from an older Tauri
  version of the app.
- Window and controls: Rune (github.com/anomalyco/rune), a native Rust UI.
- Terminal: `alacritty_terminal`, with a tile layer drawn over the text.
- Packages: cargo-packager. The settings are in `src-tauri/Packager.toml`.
- Release scripts: Node, in `scripts/`. pnpm installs only vitest for their
  tests.

## Layout

| Path | Contents |
|---|---|
| `src-tauri/src/ui/` | The Rune window. `terminal_view.rs` draws the terminal and the tile layer. `model.rs` holds the view logic without Rune. |
| `src-tauri/src/controller.rs` | The interface between the UI and the backend. |
| `src-tauri/src/term/` | The terminal: stream decoding, the emulator, keys, and the size. |
| `src-tauri/src/overlay/` | Which cells show a tile, and the draw operations for them. |
| `src-tauri/src/statelog/` | The LLM state log. `snapshot.rs` makes the text. `mod.rs` writes only known filenames. |
| `src-tauri/src/session.rs` | The transport interface. SSH and local play share it. |
| `src-tauri/src/ssh.rs` | The SSH transport. |
| `src-tauri/src/local.rs` | Local play in a pseudo-terminal. Unix only. |
| `src-tauri/src/demux.rs` | Splits `vt_tiledata` escape codes out of the terminal stream. |
| `src-tauri/src/glyph.rs` | Decodes tile numbers and glyph flags. |
| `src-tauri/src/tileset.rs` | Tile sheet geometry and manifests. |
| `src-tauri/src/autologin.rs` | The dgamelaunch login state machine. |
| `src-tauri/src/profiles.rs` | Profile storage. Passwords go to the keychain. |
| `src-tauri/examples/` | Developer tools. `tiles2png` builds a tile sheet. `appicon` draws the icon. `capture` records server bytes. |
| `src-tauri/Packager.toml` | The cargo-packager settings. |
| `scripts/` | Release scripts. Tests live beside each file. |

Tests for the Rust code live in each file, and in `src-tauri/tests/`.

## Commands

The `pnpm run` commands call cargo. You can also run cargo in `src-tauri/`.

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

The packages go to `src-tauri/target/release/packages`. `app:build` needs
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
space. `decode_stream` in `src-tauri/src/term/decode.rs` decodes UTF-8 where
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

One command does the whole release.

```sh
pnpm run ship              # 0.1.2 -> 0.1.3
pnpm run ship -- minor     # 0.1.2 -> 0.2.0
pnpm run ship -- --dry-run # show the changes, write nothing
```

It bumps the version in the four files that record it (`package.json`,
`src-tauri/Cargo.toml`, `src-tauri/Packager.toml`, `src-tauri/Cargo.lock`),
commits, tags, pushes, waits for the workflow to build macOS, Windows and Linux
with cargo-packager, writes the release notes from the commit subjects,
publishes, and waits for the Homebrew tap.

The macOS job signs with the Developer ID certificate and notarises with an App
Store Connect key. Both come from repository secrets: `APPLE_CERT_P12` (base64
of the `.p12`), `APPLE_CERT_PASSWORD`, `APPLE_API_KEY_P8` (the `.p8`, raw or
base64), `APPLE_API_KEY_ID` and `APPLE_API_ISSUER_ID`. The job runs
`scripts/release-macos.mjs`, the same script a Mac can run by hand.

To build macOS on a Mac instead, run `pnpm run release:macos`. Its notary
credentials come from `.env.release`, which git ignores. Copy
`.env.release.example` and fill it in. It can name an App Store Connect key by
path, or by 1Password reference to keep the key off the disk. With no such
file, the release uses the Apple ID and app-specific password in the
`nethack-tiles-notary` keychain item.

If a step fails after the tag exists, finish the rest with `pnpm run ship --
--finish`. Do not start again from the bump.

The notes must thank the people who helped. After the release is published,
put a line at the top of the notes that names each bug reporter and each
contributor by GitHub handle, with their issue and pull request numbers. Use
`gh release edit`. Commit authors do not show who reported a bug, so look at
the issues that the commits close. Do not thank bots.

The order matters. Publication starts the tap job, and that job reads the macOS
build from the release. A build that arrives after publication updates nothing.

### Two things must both carry a notarisation ticket

The bundler notarises the `.app`. It then builds the `.dmg` around the app. The
disk image has no ticket at that point.

Homebrew does not see the problem. It downloads with curl, which sets no
quarantine flag, and copies out an app that has a ticket.

A browser sets the quarantine flag on the `.dmg`. The system then checks the
disk image, not the app inside it. An image without a ticket fails.

`pnpm run release:macos` notarises both. It checks both with `spctl` before it
uploads anything. Version 0.1.1 shipped without an image ticket. Do not remove
these checks.
