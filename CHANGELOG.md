# Changelog

What changed in WittyDisc, newest first. What changed before it had a repository of its own is in the
[WittyMediaServer changelog](https://github.com/wittywilla/WittyMediaServer/blob/master/CHANGELOG.md).

## Unreleased

- **A disc opens as soon as a scan lists it.** It was refused once ("Another player plays it") in the moment before the server had asked the modules about it.
- **A player can offer Skip on a Java disc's opening clips.** `bdj.skip` names the key that asks the disc to pass a short clip, where the disc's rules allow one.
- **A scene picture made again shows at once.** Browsers ask each time and are told when what they hold is still right.
- **A scene opens at its place.** A film is streamed whole, and the player goes to the scene inside it; you can also go back before it.
- **One list of a disc's titles for everyone.** `disc.playback` 1.3.0's `titles` gives each title a name (and where it is from), its class, whether it is a bonus feature, a picture, and its sound and subtitle tracks. A chosen film changes which titles are bonus features, and an administrator's names win.

## 0.5.0

### Developer notes

- **DVD and Blu-ray players can be on together.** The shared feature is `disc.playback.dvd` or `disc.playback.bluray`: `playback`, `manifest_fragment` and `write_contract` take the name. A disc the server names itself (kind `movie`, the module's word `dvd-iso` or `bluray-…`) opens a session too (`is_ours`).

- **A movie or a series is the disc's kind.** Choosing what is on a disc also sets the item's kind, on its own, where the module lists `movie` and `show` in `extends.scan.itemKinds`. The clip prepared early is asked for with `warm`.
- **The next menu clip is prepared early.** `Session::upcoming` says which clip follows a menu's intro when nobody does anything, and `witty-disc-routes` starts its stream before the showing one ends, so menus go on without a gap. A stream prepared for a screen the viewer left is ended at once. A session that doesn't answer it works as before.
- **A second sound and a second picture.** A `Media` can carry `second_audio` (a commentary to mix in) and `second_video` (picture in picture), and a `TitleView` lists what the disc offers. New actions `secondaryAudio` and `secondaryVideo` turn them on and off. `witty_disc_routes::transcode` asks the host for the stream, asks again without what the host can't do, and `Stream.without` says what is missing. A viewer can choose what happens to a high-dynamic-range picture (`hdr` when a disc is opened).
- **A session can say what it does in the log,** by the topics `nav`, `menus` and `bdj` (`witty_disc_session::log`). Nothing is made of a line nobody asked for, and a line has no file path, title or person in it.
- **One read-ahead for a disc.** `witty_isofs::ReadAhead` reads up to half a megabyte ahead of a reader that reads on, and drops it on a jump. All files of a disc share one, and `CachedImage::of` shares one small cache (`DiscCache`) too: an open disc keeps at most 1.5 MiB of what it read, however many files it has.
- **A person's limits hold on an open disc.** `Discs::limits_changed`, for a module's `user.limits.changed`, closes the discs a person may no longer see and ends their streams. `routes_of` takes the module's own `Discs`. A `Stream` carries the host's `session`.
- **"Disc settings" is for administrators only,** its menu entry and `GET /dialogs/disc-settings/{item}` too: a viewer could open it and change nothing. A module declares the route as `x-witty-auth: admin`.
- **What is on a disc is said on its item.** `say_content`, `DiscSettings::content_words` and `content_facet` give an administrator's choice of a movie or a TV series as a field a library can group by.
- **WittyDisc is a library now, not a module.** Its crates are what WittyDVD, WittyBluray and WittyMediaPlayer share: `witty-disc-fs` reads a disc wherever it is, and `witty-disc-routes` serves the disc player's routes for a disc module, with the contract in `contract/disc-playback.openapi.json`. The web disc player moved into WittyMediaServer's web app, and `module.json`, the SDUI files and `web/` are gone. A release is a tag of the crates; there is no bundle.
- **The disc image reader and the player's session contract are Rust now** (`witty-isofs`, `witty-disc-session`), with every test of the Go library carried across. No Go is left in this repository. Lists the session used to send as `null` are now empty lists; the player reads both alike.

## 0.4.0

### What's new

- **Made for WittyMediaServer 0.9.** Module API 6, built with WittyModule 0.6.0, for servers 0.9.0-alpha to 0.9.x. Servers 0.8.x keep the 0.3.x line.

### Changed and fixed

- **The old "show the remote for discs" switch is gone** (#24). Whether the remote shows is the viewing settings' choice, the same for every video; a browser that had only the old switch on shows the remote again once it is turned on there.

### Developer notes

- `DvdPlayer` no longer reads `wms.remote.dvd` and gives `useViewPrefs` no default for the remote. 0.9.0 keeps nothing for settings from before it, so the old key is not moved either.

## 0.3.6

- **Updated dependencies:** react-router-dom from 7.18.5 to 7.18.6; actions/setup-go from 7.0.0 to 7.1.0; esbuild from 0.27.7 to 0.28.2.

## 0.3.5

- **Back on any TV remote** closes a disc's pop-up menu or leaves the player. Some remotes' Back button did nothing.
- **On a television,** the title line says "Back closes" and "Menu button" for the pop-up menu, instead of Esc and "Menu key".

## Developer notes for 0.3.5

- `DvdPlayer.tsx`: Back is also `Back` and `XF86Back`; `onTv()` (the server's `html.tv-mode`) picks the remote's words (docs/TV-MODE.md).

## 0.3.4

- **Fixed: seeking on a Blu-ray** no longer stalls and skips ahead. A seek now waits however long the disc takes, and only steps over a real gap.

## 0.3.3

- DVD menu: Resume and Play movie are normal-sized buttons in one row with Remote and the settings, as the host's player bar lays them out (they were stretched across two rows). The web test runs on Windows.

## 0.3.2

- Signed with the module key: 0.3.1 was signed with another key, so no server could install it.

## 0.3.1

- The first published release on module API 5, with the WittyModule 0.5.4 workflows. The tag v0.3.0 was made with workflows that couldn't build it and was never published.

## 0.3.0

- Built on WittyModule 0.5.4 and module API 5.
- **WittyDisc 0.3.0: module API 5, with a web part.** The disc player WittyDVD and WittyBluray share in WittyMediaServer's web app is WittyDisc's: the player with the disc's own menus, its remote and another device steering it (`players: disc`), Settings' DVDs and Blu-rays (`settings: discs`, after Playback), and an administrator's Disc settings and "Name titles and scenes" in a title's menu. It is delivered as a web bundle (`index.js`), which WittyDVD and WittyBluray bring with them; the Go library still reaches a server inside them. The disc sessions it opens, their streams and the refusal of encrypted discs stay the server's, and so do the settings, which the server's sessions read. Its `sdui.json` carries only its theme scope: on every other app a disc plays in the app's own player.
- **WittyDisc 0.2.1:** A small file that UDF keeps inside its file entry is read from where the entry holds it. It was read from the end of the entry's block, which gave the wrong bytes. It says it works with WittyMediaServer up to 0.8.x.
- **WittyDisc 0.2.1:** Discs that were burned or rewritten read too. A rewritable disc's sparable partition is read through its sparing table, and an incrementally written disc's virtual partition through the allocation table at its end; a disc that lacks one is refused with a reason rather than read wrongly. Extended allocation descriptors are read, and so are file entries that a rewritable disc replaced with newer ones.
- **WittyDisc 0.2.1:** Part of a file the disc does not record (allocated but not written, or not allocated) reads as zeros. It was read from whatever lay at that place on the disc, or left out so the rest of the file came too early. Such a part is an extent marked `Zero`, with an offset of -1, so a program handed the extents can't take it for bytes of the image. A file longer than its extents reads as zeros to its end, and extents longer than the file end where it does.
- **WittyDisc 0.2.1:** On a Blu-ray, a directory or file whose blocks lie in two pieces of the metadata file is read from both. The metadata file's mirror is used when the main copy can't be read, and also when it leads nowhere or to a damaged directory. One directory that can't be read no longer loses the rest of the disc, and an image that ends early stops a read there instead of filling in from the next extent.
- **WittyDisc 0.2.1:** Room for any real disc: directories up to 64 MB and 32 levels deep, files in any number of extents (a few million across the disc), and the reserve copy of the volume descriptors when the main one is damaged.

- Module API 3 and WittyMediaServer 0.6.0-alpha: this is how a server gets it now, with no copy compiled in.
- WittyDisc is now a project of its own, developed and released from this repository.
