# Go to Rust port

The Go library (`isofs`, `session`, and the manifest embed in `module.go`) is now two crates of a Cargo
workspace: `crates/witty-isofs` and `crates/witty-disc-session`. The web part moved into WittyMediaServer's web app
(`web/src/player/disc/`, wittywilla/WittyMediaServer#1112) and is gone from here.

Every exported Go name, and what it became. Tests are the Rust test that covers it (`-` for none).

## isofs -> `witty-isofs`

| Go name | Rust name | Test |
|---|---|---|
| `const Sector` | `SECTOR` (`i64`) | `open_iso`, `udf_allocation` |
| `type Extent` (`Offset`, `Length`, `Zero`) | `Extent` (`offset`, `length`, `zero`; JSON names and `omitempty` kept) | `udf_allocation` |
| `type File` (`Path`, `Size`, `Extents`, `IsDir`) | `File` (`path`, `size`, `extents`, `is_dir`; JSON `isDir`) | `udf_embedded_file` |
| `type Disc` (`Path`, `Format`, `Label`) | `Disc` (`path`, `format`, `label`) | `open_from_file` |
| `Disc.Format` string `"udf"`, `"iso9660"` | `Format::{Udf, Iso9660}`, `Format::as_str` | `open_iso`, `udf_allocation` |
| `var ErrNotFound` | `Error::NotFound(path)` | `fuzz_open` (reads a name that is not there) |
| `io.EOF` from reads | `Error::Eof` | `udf_truncated_image` |
| `func Open(p)` | `Disc::open(path)` | `open_from_file` |
| (test-only `Disc{...}` + `index`) | `Disc::from_image(path, image, size)`, trait `Image` | `open_iso` and every UDF test |
| `Disc.Close()` | dropping the `Disc` closes the file | `open_from_file` |
| `Disc.Size()` | `Disc::size` | `read_file_claiming_huge_size` |
| `Disc.Files()` | `Disc::files` | `udf_metadata_partition`, `udf_many_files_and_deep_folders` |
| `Disc.Find(p)` | `Disc::find` | `open_from_file`, `udf_embedded_file` |
| `Disc.ReadFile(p, max)` | `Disc::read_file` (returns `(bytes, Result)`, as Go returned both) | `open_iso`, `read_file_claiming_huge_size`, `udf_truncated_image` |
| `Disc.ReadAtFile(f, buf, off)` | `Disc::read_at_file` (returns `(n, Result)`) | `udf_allocation`, `udf_embedded_file` |
| `Disc.ReadSectors(first, count)` | `Disc::read_sectors` | `fuzz_open` |
| `Disc.Reader(f)` (`io.ReaderAt`) | `Disc::reader` -> `FileReader`, which implements `Image` | - |

## session -> `witty-disc-session`

| Go name | Rust name | Test |
|---|---|---|
| `type Presentation` | `Presentation` | `json_keeps_the_field_names_and_omissions` |
| `type Media` | `Media` (`Type` -> `kind`, `Loop` -> `r#loop`) | `new_media_lays_out_segments` |
| `type Segment` | `Segment` | `new_media_lays_out_segments` |
| `type Menu` | `Menu` | - |
| `type ButtonView` | `ButtonView` | - |
| `type TitleView` | `TitleView` | - |
| `type Track` | `Track` | - |
| `type SubEvent` | `SubEvent` | - |
| `type Location` | `Location` | - |
| `type Prefs` | `Prefs` | `host_needs_a_disc` |
| `type Action` (`Type` -> `kind`) | `Action` | `json_keeps_the_field_names_and_omissions` |
| `type TitleInfo` | `TitleInfo` | - |
| `type Info` | `Info` | - |
| `type Session` interface | trait `Session` | `host_needs_a_disc` |
| `Session.Info/Start/PlayTitle` | `info`, `start`, `play_title` | - |
| `Session.Do` | `do_action` (`do` is a Rust keyword) | - |
| `Session.Locate/Art/Sound/Subtitles/SubPic/Close` | `locate`, `art`, `sound`, `subtitles`, `sub_pic`, `close` | - |
| `type Opener` | `Opener` (boxed `FnMut`) | `host_needs_a_disc` |
| `CodeProtected`, `CodeNoMedia`, `CodeNotVideo`, `CodeAudioCD`, `CodeUnreadable`, `CodeMissing` | `CODE_PROTECTED`, `CODE_NO_MEDIA`, `CODE_NOT_VIDEO`, `CODE_AUDIO_CD`, `CODE_UNREADABLE`, `CODE_MISSING` | `host_needs_a_disc` (`CODE_PROTECTED`) |
| `type RefusalError` + `Error()` | `RefusalError` (Display is the message) | `host_needs_a_disc` |
| `MsgDVDProtected`, `MsgBlurayProtected`, `MsgDriveUnreadable`, `MsgNoMedia`, `MsgAudioCD`, `MsgNotVideo` | `MSG_DVD_PROTECTED`, `MSG_BLURAY_PROTECTED`, `MSG_DRIVE_UNREADABLE`, `MSG_NO_MEDIA`, `MSG_AUDIO_CD`, `MSG_NOT_VIDEO` | `host_needs_a_disc` (`MSG_DVD_PROTECTED`) |
| `IsProtected(err)` | `is_protected` | `host_needs_a_disc` |
| `PlainReason(err)` | `plain_reason` | `host_needs_a_disc` |
| `StopPresentation(serial, reason)` | `stop_presentation` | `json_keeps_the_field_names_and_omissions` |
| `type Extent` (session) | `Extent` | `new_media_lays_out_segments` |
| `NewMedia(...)` | `new_media` | `new_media_lays_out_segments` |
| `type OpenReply` | `OpenReply` | - |
| `type Host` (`Open`) | `Host` (`open`, `Host::new`) | `host_needs_a_disc` |
| `Host.Close()` | `Host::close` | - |
| `Host.Handle(method, raw)` returning `(any, []byte, error)` | `Host::handle(method, raw)` returning `Result<(Reply, Option<Vec<u8>>), BoxError>`; `Reply` is the enum of results; `HostError::{NoDisc, UnknownCall}` | `host_needs_a_disc` |

## module.go -> `witty-disc-session`

| Go name | Rust name | Test |
|---|---|---|
| `ManifestJSON` (`go:embed module.json`) | `MANIFEST_JSON` (`include_bytes!`) | `manifest_is_the_modules_json` |

## Go tests -> Rust tests

| Go test | Rust test |
|---|---|
| `TestOpenFromFile` | `tests::open_from_file` |
| `TestOpenISO` | `tests::open_iso` |
| `TestDirectoryLoopsDontExplode` | `tests::directory_loops_dont_explode` |
| `TestReadFileClaimingHugeSize` | `tests::read_file_claiming_huge_size` |
| `TestUDFNegativeSizes` | `tests::udf_negative_sizes` |
| `TestUDFHugeDescriptorLengths` | `tests::udf_huge_descriptor_lengths` |
| `TestUDFEmbeddedFile` | `tests::udf_embedded_file` |
| `TestUDFEmbeddedFileClaimingMore` | `tests::udf_embedded_file_claiming_more` |
| `FuzzOpen` (its seeds) | `tests::fuzz_open` |
| `TestUDFAllocation` (11 cases) | `udf_tests::udf_allocation` (same 11 cases) |
| `TestUDFEmbeddedDirectoryInExtendedEntry` | `udf_tests::udf_embedded_directory_in_extended_entry` |
| `TestUDFMetadataPartition` (5 cases) | `udf_tests::udf_metadata_partition` |
| `TestUDFSparablePartition` (3 cases) | `udf_tests::udf_sparable_partition` |
| `TestUDFVirtualPartition` (3 cases) | `udf_tests::udf_virtual_partition` |
| `TestUDFUnknownPartitionMap` | `udf_tests::udf_unknown_partition_map` |
| `TestUDFManyFilesAndDeepFolders` | `udf_tests::udf_many_files_and_deep_folders` |
| `TestUDFTruncatedImage` | `udf_tests::udf_truncated_image` |
| `TestNewMediaLaysOutSegments` | `tests::new_media_lays_out_segments` (session crate) |
| `TestHostNeedsADisc` | `tests::host_needs_a_disc` (session crate) |

New in Rust: `manifest_is_the_modules_json` and `json_keeps_the_field_names_and_omissions`.

## Differences

- `FuzzOpen` ran Go's fuzzing engine on demand and its seeds with every test. The seeds run as `fuzz_open`;
  there is no fuzzing engine in the Rust tests.
- A Go `nil` slice marshals as `null`; an empty `Vec` marshals as `[]` (for the fields that are not `omitempty`).
- Floats that are whole numbers marshal as `3.0` where Go wrote `3`: the same JSON number.
- Names that are not UTF-8 (ISO 9660 records, UDF 8-bit strings) are read with replacement characters, which
  is what Go's JSON encoder did to them on the way out.
- Lookup upper-casing uses only one-character-to-one-character mappings, as Go's `strings.ToUpper` does.

## 0.10: from a module to a library (2026-12-16)

Decisions, each made without waiting as the owner asked, with why:

1. **WittyDisc isn't a module any more.** `module.json`, `integration.json`, `sdui.json` and `sdui/` are gone. Its
   crates are what WittyDVD, WittyBluray and WittyMediaPlayer share; API 7 shares code as crates, not modules.
2. **The disc player belongs to the apps.** The web app and the Rust client draw it from the contract, the same on
   every platform (TV apps too). A module view can't carry video or reach another module. `web/` moved into the
   server's web app (`web/src/player/disc/`, wittywilla/WittyMediaServer#1112) and is gone from here, with
   `package.json` and `scripts/`.
3. **One set of disc routes, `witty-disc-routes`,** replaces the server's `api_dvd.go` and the generic half of its
   `dvdsession` and `bdsession` (the session table, limits and sweep). WittyDVD and WittyBluray mount it with their
   engine's `Opener`. The engine-specific half (menus, VM steps) is in each engine's `Session`.
4. **`witty-disc-fs`** lets one engine read a local disc (the player) and an item's files through the Host API
   (the modules), so the engines need no file paths, which a module's sandbox doesn't give.
5. **Contract v2:** `Start` (disc, menu, title, from, item), the viewer's region, parental and BD-J preferences,
   pointer actions, `current()`, the BD-J view and poll (`Bdj`, polled without holding the session), `Info.hasMenus`
   and `stereo3d`. The helper protocol (`Host`) is gone: nothing runs an engine as a helper.
6. **Streams** come from the host's `transcode` with the presentation's byte ranges (`Streamer`); the host checks
   the ranges lie inside the item's files and refuses scrambled ones.

| Go (server) | Rust | Test |
|---|---|---|
| `dvdsession.whoMakesWay`, `bdsession` the same | `manager::who_makes_way` | `tests::opening_a_disc_only_evicts_your_own_first`, `tests::the_fifth_disc_of_an_account_closes_its_oldest` |
| `Manager.sweep`, `sweepSoon` | `Discs::sweep`, `sweep_soon` | `tests::sweep_only_while_discs_are_open` |
| `handleDVDOpen` (encrypted → 403) | `routes` `openDisc`, `manager::refusal` | `tests::protected_discs_are_refused_plainly` |
| `handleDVDGet`, `Action`, `Close` | `getDiscSession`, `discAction`, `closeDiscSession` | `tests::open_act_and_close_a_disc` |
| overlay, highlight, effect, sound, still, subs, sub, BD-J poll and frame | `discArt`, `discSound`, `discSubtitles`, `discSubPicture`, `discJavaPoll`, `discJavaFrame` | `tests::the_contract_names_every_route_and_no_other` |
| presentation JSON | `witty-disc-session` types | `tests::the_contract_has_every_field_the_types_send` |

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

## The `disc.playback` shared feature

Another module, such as WittyTV's disc channels and clip preview, plays a disc's titles without its menus
through the shared feature `disc.playback` 1.2.0. The contract is `contract/disc.playback.json`.

| Call | Request | Answer |
|---|---|---|
| `titles` | `{item, ttn?}` | `{kind, main, titles: [{n, durationSec, chapters, main?, scenes?}]}`. The title asked for (0 is the main one) carries `scenes: [{n, start, label?}]`. A scene ends where the next starts, and the last ends at the title's end. Only that title is started, because a disc may have hundreds |
| `stream` | `{item, ttn?, chapter?}` (title 0: the main one; chapter 0: the start) | `{ttn, url, token, durationSec}`: the host's stream of that title, from that chapter |

A disc module offers it in three steps:
1. Call `witty_disc_routes::playback::playback(module, &config)` on its `Module`.
2. Merge `playback::manifest_fragment()` into `witty.json`. The fragment holds `provides` and the
   `features.provide` permission.
3. Have its build call `playback::write_contract(package_root)`.

The caller declares `uses: [{"name": "disc.playback", "range": ">=1.0.0 <2.0.0"}]` and the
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
