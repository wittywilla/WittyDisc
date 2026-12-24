# WittyDisc: the Rust crates

WittyDisc is a Cargo workspace of crates that WittyDVD, WittyBluray and WittyMediaPlayer share. It is a library, not a module of its own. The crates:

- `witty-isofs`: reads files out of UDF and ISO 9660 disc images without mounting them.
- `witty-disc-fs`: reads a disc from a folder, an image file, a drive, or an item's files handed over by range.
- `witty-disc-session`: the contract between a disc engine and a player.
- `witty-disc-routes`: the routes every app's disc player calls, served by a disc module for its engine. The contract is `contract/disc-playback.openapi.json`.
- `witty-disc-check`: the disc check that every module shares.
- `witty-disc-image`: disc images read as discs (cue, toc, ccd, nrg, mdf, chd, iso and raw), their tracks and sectors, with no network.
- `witty-disc-drive` and `witty-cd-drive`: optical drives through a native helper, and the helper itself.
- `witty-disc-wire`: the frames between a disc program and its native helper.

Nothing here unlocks copy protection. The library is safe Rust (`unsafe` is forbidden), reads images with positioned reads, and decrypts nothing.

## Shipping the dialog views

"Disc settings" and "Name titles and scenes" are two small web apps (plain HTML, CSS and JS, no build step) in
`views/` at the top of this repository. They talk to the module only through the host's view bridge
(`witty.call("discSettingsDialog" | "discSettingsSave" | "discNamesDialog" | "discNamesSave", { path: { item } })`),
read the item from `witty.params.item` and the theme from `hello.theme`, and close with `witty.close()`.

`witty pack` copies everything under each `views.<name>.root` from the module's project folder and nothing else, so
the files have to be on disk there when it runs. `witty_disc_routes::views` embeds them (`include_str!`) and
`write_to(root)` writes them. For WittyDVD and WittyBluray:

1. Merge `manifest_fragment("views", &KINDS)` into `witty.json` (its `root`s are `views/disc-settings` and
   `views/disc-names`), list the four routes in the routes document, and ask for the `store` capability.
2. In `build.rs` (or the module's pack step), call `witty_disc_routes::views::write_to("views")` with the same
   `root`. It only rewrites files whose contents changed. Add `views/` to the module's `.gitignore`.
3. `witty check` (which looks for `index.html` under each root and for pages that load from outside) and
   `witty pack` then find the folders.

`views/shared/witty.js` is a copy of the SDK's `sdk/ts/bridge.js` (the SDK asks that views copy it); update it with
the SDK pin. Tests: `views::tests` in the crate, the manifest check in `tests/http.rs`, and the pure logic with
`node --test views/test/*.test.mjs` (also run by `views::tests::the_views_logic_passes_its_node_tests` when node is
installed).

## The disc playback shared feature

Another module, such as WittyTV's disc channels and clip preview, plays a disc's titles without its menus
through the shared feature `disc.playback.dvd` (DVDs) or `disc.playback.bluray` (Blu-rays) 1.2.0: the server allows one
provider per name. The contract of both is `contract/disc.playback.json`, written out under the module's own name.

| Call | Request | Answer |
|---|---|---|
| `titles` | `{item, ttn?}` | `{kind, main, titles: [{n, durationSec, chapters, main?, scenes?}]}`. The title asked for (0 is the main one) carries `scenes: [{n, start, label?}]`. A scene ends where the next starts, and the last ends at the title's end. Only that title is started, because a disc may have hundreds |
| `stream` | `{item, ttn?, chapter?}` (title 0: the main one; chapter 0: the start) | `{ttn, url, token, durationSec}`: the host's stream of that title, from that chapter |

A disc module offers it in three steps:
1. Call `witty_disc_routes::playback::playback(module, &config, playback::DVD)` on its `Module`.
2. Merge `playback::manifest_fragment(playback::DVD)` into `witty.json`. The fragment holds `provides` and the
   `features.provide` permission.
3. Have its build call `playback::write_contract(package_root, playback::DVD)`.

The caller declares `uses: [{"name": "disc.playback.dvd", "range": ">=1.0.0 <2.0.0"}]` and the
`features.use` permission.

The rules match the disc player's:
- A copy-protected disc answers 403.
- An item that isn't a disc answers 400.
- A missing title answers 404.
- The viewer's parental limits apply through the module's preferences.

The test is `tests/http.rs::another_module_lists_a_discs_titles_and_streams_one_through_disc_playback`.

## The check by path (`witty-disc-check`)

`check_path(job, rest, path, options)` opens a folder or any image the project reads, and answers a
`PathReport`: `kind` (dvd, bluray, audioCd, data, unknown), `form`, `label`, `bytes`, `protection`, `refused`
(why, in plain words, or empty), `ok`, `stopped`, `summary` (one line) and `findings`. It never fails: a path
that can't be opened is a finding. A module gives its own `Engine` to check a disc of its kind in place of the
plain check. `open_disc(path)` and `protection(fs, kind)` are the parts, for a caller that needs only those.

A module answers `extends.diagnose` with it (feature `module`; feature `cd` as well for audio CDs):

```rust
.diagnose(|cx, req| async move {
    let damage = module::chosen(&req, "damage", true);
    module::diagnose(&cx, &LINE, &req, Diagnose { want: DiscKind::AudioCd, damage, engine: None, no_turn }).await
})
```

`extends.diagnose.options` points at `views/disc-settings/diagnose-options.json`, which `views::write_to` writes with
the dialogs: `damage` (on) and `crawl` (off). The pinned SDK's `witty pack` leaves out a file only that key names, so
it lives in a view's folder. The manifest needs `extends.diagnose`, the capability `diagnose` and the event `task.cancelled`. The task hears
of progress at most once a second and at least every 20 seconds, and a cancelled one stops at its next read.

## Windows handoff

- Build and test: `cargo test --workspace` in `D:\WittyDev\Github\WittyDisc` (`ssh windows-pc`); CI runs it on
  Windows too. `witty-disc-fs` reads files with `seek_read` there.
- Not tried on Windows yet: opening a drive's device (`\\.\D:`) with `open_path`, which needs sector-aligned reads;
  WittyMediaPlayer's session owns that test.
