# Go to Rust port

The Go library (`isofs`, `session`, and the manifest embed in `module.go`) is now two crates of a Cargo
workspace: `crates/witty-isofs` and `crates/witty-disc-session`. The web part (`web/`) is unchanged.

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
