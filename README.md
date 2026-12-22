# WittyDisc

The Rust crates every disc engine and disc player shares. You don't open it yourself: WittyDVD, WittyBluray and WittyMediaPlayer are built on it, and it isn't a module of its own. WittyMediaServer's site is https://wittymediaserver.com.

| Crate | What it is |
|---|---|
| `witty-isofs` | Reads files out of UDF and ISO 9660 disc images without mounting them (the table below) |
| `witty-disc-fs` | One way to read a disc wherever it is: a folder, an image file, a drive, or an item's files a server hands over by range, with a small read cache |
| `witty-disc-session` | The contract between a disc engine and a player: what to show now, which bytes to decode, where the buttons are, the viewer's preferences and refusals |
| `witty-disc-routes` | The routes every app's disc player calls, served by a disc module for its engine, with the limits on open discs (16 on a server, 4 per account, 30 idle minutes). The contract is [`contract/disc-playback.openapi.json`](contract/disc-playback.openapi.json) |
| `witty-disc-check` | The disc check every module shares: opens a folder or an image by its path and says what is on it, what is damaged and whether it is copy-protected; the damage scan; the line checks wait in; and a module's answer to `extends.diagnose` (feature `module`) |

Nothing here unlocks copy protection: a scrambled DVD or an AACS Blu-ray is refused with a plain message.

<!-- pictures -->

![A DVD menu, read from a disc image without mounting it](docs/images/dvd-menu.webp)

<sub>WittyDVD showing a menu that WittyDisc read from the image. [Sintel](https://durian.blender.org/), Blender Foundation, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).</sub>

![A shelf of disc images](docs/images/discs.webp)

<sub>Disc images on a shelf in WittyMediaServer. From a test server. The server's [credits list](https://github.com/wittywilla/WittyMediaServer/blob/v0.9.0-alpha/docs/images/CREDITS.md) names everything shown.</sub>

<!-- /pictures -->

## What it does

| Format | Used by | Details |
|---|---|---|
| UDF 1.02 | DVD-Video | The file system DVD players read |
| UDF 2.50 | Blu-ray | Metadata partitions, extended file entries, chained allocation descriptors for large files, and the mirror copy of the metadata when the main one can't be read |
| UDF 1.50 to 2.60 | Burned and rewritable discs | Sparable partitions (through the sparing table), virtual partitions (through the allocation table at the end of the disc), extended allocation descriptors, and parts of files the disc doesn't record, which read as zeros |
| ISO 9660 | DVD bridge discs | A fallback, including multi-extent files over 4 GiB |

- **Files as byte ranges:** each file's size and the ranges it occupies, so a very large stream is read in place, or handed to FFmpeg, and never copied. A range marked `Zero` (offset -1) is part of a file the disc doesn't record, and reads as zeros.
- **Safe with damaged images:** sizes and depths are bounded, descriptor chains are limited, and nothing is trusted to be where it claims.
- It decrypts nothing, and no media comes with it.

The `session` package is the contract between a player and a disc engine's module: what to show, which bytes to decode and where the buttons are.

## How it fits

WittyDisc is a module of WittyMediaServer, in two halves. The web part is a module of its own in the store (a `web` module, built for module API 6), and a core one: [WittyDVD](https://github.com/wittywilla/WittyDVD) and [WittyBluray](https://github.com/wittywilla/WittyBluray) name it in `requires`, so a server adds it before either of them, and as a core module it can't be taken off a server. The Rust library reaches a server inside those two modules. The disc sessions the player opens, the streams and the refusal of encrypted discs stay with the server.

## How to get it

There's nothing to add by hand. Add WittyDVD or WittyBluray from the module store inside WittyMediaServer, **Settings → Module store → Browse → Install**, and WittyDisc comes first.

This version is for module API 6, on WittyMediaServer 0.9.0-alpha through 0.9.x (`minServer` and `maxServer` in [module.json](module.json)). A server takes modules made for its own series only, so servers 0.8.x keep the 0.3.x line.

For a Rust program, the crates `witty-isofs` (reads ISO 9660 and UDF images) and `witty-disc-session` (the JSON contract between a disc player and a disc engine) are in this repository's Cargo workspace:

```toml
[dependencies]
witty-isofs = { git = "https://github.com/wittywilla/WittyDisc" }
witty-disc-session = { git = "https://github.com/wittywilla/WittyDisc" }
```

## What it needs

Rust 1.96 or newer. The library is safe Rust (`unsafe` is forbidden) and reads images with positioned reads, never loading one whole. `witty-isofs`, `witty-disc-fs` and `witty-disc-session` depend on `serde`, `serde_json` and `thiserror` only; `witty-disc-routes` adds the WittyModule SDK and `tokio`. The disc player the apps draw lives in each app: the web app's is `web/src/player/disc/` in WittyMediaServer.

## Platforms

It's plain Rust, and CI lints it for Windows and Linux. Its tests have been run on macOS. [docs/RUST-PORT.md](docs/RUST-PORT.md) lists what each Go name became.

## Building and testing

What CI runs, on Linux, macOS and Windows:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

| Call in `witty-isofs` | Does |
|---|---|
| `Disc::open(path)` | Opens an image: UDF first, then ISO 9660 |
| `files()`, `find(path)` | Every file, or one by path, ignoring case |
| `read_file(path, max)` | A whole file, with a size cap |
| `reader(file)` | A positioned reader over a file's ranges |

**Working on a Mac?** Start with WittyMediaServer's [MAC-START-HERE.md](https://github.com/wittywilla/WittyMediaServer/blob/v0.9.0-alpha/MAC-START-HERE.md): what to install, what to clone, and every Mac task in order: this module's is item 7.1 (wittywilla/WittyMediaServer#571).

## Licence

GNU Affero General Public License v3.0 (or later): see [LICENSE](LICENSE) and [NOTICE](NOTICE). If you redistribute it or build on it, please keep the NOTICE attribution.


<!-- module-kit -->
## Releasing

A version tag builds the bundle for the browser, signs the checksum list, and publishes a release that servers can install.

Versions move in small steps as work lands. `go run github.com/wittywilla/wittymodule/cmd/wittymodule@v0.6.0 bump .` raises it
everywhere it is written (add `-part minor` for a bigger step). A bump isn't a release: nothing is
tagged or published until you tag it. CI fails when code changed since the last tag and the version
didn't, because tags never move.

To release:

1. Check that `version` in `module.json` is the one to publish, with the bump committed.
2. Tag that commit and push the tag: `git tag vX.Y.Z`, then `git push origin vX.Y.Z`. A tag with a
   suffix, such as `v1.2.0-beta`, is published as a prerelease.
3. Watch the *Actions* tab. The signing step uses the `WMS_SIGNING_KEY` secret of the `release` environment, and nothing is published without it.

To take a version back, run the *withdraw* workflow from the *Actions* tab. It adds the version to a signed list on the release tagged `withdrawals`, which servers read.

Licensed under AGPL-3.0-or-later: see [LICENSE](LICENSE) and [NOTICE](NOTICE).
<!-- /module-kit -->

## Legal

WittyDisc is an independent open-source project. It isn't associated with, sponsored by or endorsed
by the owners of the DVD or Blu-ray formats, any film studio or any other player project. It reads
disc images you already have. It doesn't decrypt anything and no media comes with it: you're
responsible for having the rights to what you open. Any third-party names here only describe what it
works with, and belong to their owners. It's provided “as is”, with no warranty; see
[LICENSE](LICENSE). Local law applies to how you use it. This isn't legal advice.
