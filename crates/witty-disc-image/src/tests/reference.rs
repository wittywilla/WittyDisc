// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Cross-checks against the reference libraries, on images made here:
//! - libcdio reads each image's tracks, lead-out and CD-TEXT;
//! - libcdio-paranoia rips every track;
//! - the flac tool decodes the FLAC written here and encodes FLAC that is read here;
//! - libdiscid gives the disc ids.
//!
//! Every answer must match to the sector and the byte.
//!
//! `xcheck.c` is built with the system's C compiler against the installed libraries. CI installs
//! them on Linux and macOS. A missing library fails these tests: it never skips them. Windows has
//! no packaged libcdio, so these tests don't run there; the code they check is the same on every
//! system.

use super::{
    nrg::{NrgBuilder, ce, cues, cuex, dao, dt},
    util::{open_arc, read_all, tone, write},
};
use crate::{Disc, SECTOR_BYTES, Stream, Toc};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
};

/// The helper, built once per test run.
fn xcheck() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let dir = tempfile::Builder::new()
            .prefix("witty-xcheck")
            .tempdir()
            .unwrap()
            .keep();
        let src = write(&dir, "xcheck.c", include_bytes!("xcheck.c"));
        let bin = dir.join("xcheck");
        let flags = Command::new("pkg-config")
            .args([
                "--cflags",
                "--libs",
                "libcdio_paranoia",
                "libcdio_cdda",
                "libcdio",
                "libdiscid",
            ])
            .output()
            .expect("pkg-config is needed to build the reference cross-checks");
        assert!(
            flags.status.success(),
            "install libcdio, libcdio-paranoia and libdiscid with their headers: {}",
            String::from_utf8_lossy(&flags.stderr)
        );
        let flags = String::from_utf8(flags.stdout).unwrap();
        let out = Command::new("cc")
            .arg("-O1")
            .arg("-o")
            .arg(&bin)
            .arg(&src)
            .args(flags.split_whitespace())
            .output()
            .expect("a C compiler (cc) is needed to build the reference cross-checks");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        bin
    })
}

/// Runs a tool and gives what it printed; it must succeed.
fn run(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Names the image by its file name, run in its folder: libcdio finds a TOC file's data files from
/// the folder it runs in.
fn in_folder<'a>(cmd: &'a mut Command, image: &Path) -> &'a mut Command {
    cmd.arg(image.file_name().unwrap())
        .current_dir(image.parent().unwrap())
}

/// What libcdio reads from an image.
#[derive(Debug, Default)]
struct Listed {
    /// Number, start, pregap (`None` when libcdio doesn't know it), audio.
    tracks: Vec<(i64, i64, Option<i64>, bool)>,
    lead_out: i64,
    /// Track (0 for the disc), field, value; sorted.
    text: Vec<(i64, String, String)>,
}

fn libcdio(image: &Path) -> Listed {
    let mut l = Listed::default();
    for line in run(in_folder(Command::new(xcheck()).arg("toc"), image)).lines() {
        let w: Vec<&str> = line.splitn(4, ' ').collect();
        match w[0] {
            "track" => {
                let f: Vec<&str> = line.split(' ').collect();
                let pregap: i64 = f[5].parse().unwrap();
                l.tracks.push((
                    f[1].parse().unwrap(),
                    f[3].parse().unwrap(),
                    (pregap >= 0).then_some(pregap),
                    f[6] == "audio",
                ));
            }
            "leadout" => l.lead_out = w[1].parse().unwrap(),
            "text" => l
                .text
                .push((w[1].parse().unwrap(), w[2].into(), w[3].into())),
            _ => panic!("xcheck said {line:?}"),
        }
    }
    l.text.sort();
    l
}

/// The disc's and its tracks' CD-TEXT as libcdio lists it.
fn our_text(d: &Disc) -> Vec<(i64, String, String)> {
    let mut out = Vec::new();
    let texts = std::iter::once((0, &d.text)).chain(d.tracks.iter().map(|t| (t.number, &t.text)));
    for (n, t) in texts {
        for (field, v) in [
            ("title", &t.title),
            ("performer", &t.performer),
            ("songwriter", &t.songwriter),
            ("composer", &t.composer),
            ("arranger", &t.arranger),
            ("message", &t.message),
        ] {
            if !v.is_empty() {
                out.push((n, field.to_string(), v.clone()));
            }
        }
    }
    out.sort();
    out
}

/// The image reads here as libcdio reads it: the same tracks at the same sectors, the same
/// lead-out, the same CD-TEXT.
fn same_toc(image: &Path) -> Arc<Disc> {
    let d = open_arc(image);
    let lib = libcdio(image);
    let ours: Vec<(i64, i64, bool)> = d
        .tracks
        .iter()
        .map(|t| (t.number, t.start, t.audio))
        .collect();
    let theirs: Vec<(i64, i64, bool)> = lib.tracks.iter().map(|t| (t.0, t.1, t.3)).collect();
    assert_eq!(ours, theirs, "{}: the tracks", image.display());
    for (t, l) in d.tracks.iter().zip(&lib.tracks) {
        if let Some(pregap) = l.2 {
            assert_eq!(
                t.pregap,
                pregap,
                "{}: track {}'s pregap",
                image.display(),
                t.number
            );
        }
    }
    assert_eq!(
        d.tracks.last().unwrap().end,
        lib.lead_out,
        "{}: the lead-out",
        image.display()
    );
    assert_eq!(our_text(&d), lib.text, "{}: the CD-TEXT", image.display());
    d
}

/// libcdio-paranoia rips every track to the same bytes as a rip here. Paranoia gives each track
/// up to the next track's index 1, so the next pregap comes along; [`Stream::track`] stops before
/// it, and [`Stream::range`] reads exactly what paranoia read.
fn same_rip(image: &Path, d: &Arc<Disc>) {
    let dir = tempfile::tempdir().unwrap();
    for t in d.audio_tracks() {
        let out = dir.path().join(format!("{}.raw", t.number));
        let said = run(in_folder(Command::new(xcheck()).arg("rip"), image)
            .arg(t.number.to_string())
            .arg(&out));
        let f: Vec<i64> = said
            .split_whitespace()
            .skip(1)
            .map(|v| v.parse().unwrap())
            .collect();
        let theirs = std::fs::read(&out).unwrap();
        let ours = read_all(&Stream::range(d.clone(), f[0], f[1]).unwrap());
        assert!(
            ours == theirs,
            "{}: track {} rips differently",
            image.display(),
            t.number
        );
        assert_eq!(
            f[0],
            t.start,
            "{}: track {} starts",
            image.display(),
            t.number
        );
        let track = read_all(&Stream::track(d.clone(), t.number).unwrap());
        assert!(
            theirs.starts_with(&track) && track.len() as i64 == t.sectors() * SECTOR_BYTES,
            "{}: track {} on its own",
            image.display(),
            t.number
        );
    }
}

/// libdiscid gives the ids given here for a table of contents.
fn same_ids(toc: &Toc) {
    let mut cmd = Command::new(xcheck());
    cmd.arg("id")
        .arg(toc.first.to_string())
        .arg(toc.last.to_string())
        .arg(toc.lead_out.to_string())
        .args(toc.offsets.iter().map(|o| o.to_string()));
    let said = run(&mut cmd);
    let mut lines = said.lines();
    assert_eq!(
        lines.next(),
        Some(format!("musicbrainz {}", toc.music_brainz_id()).as_str()),
        "{toc:?}"
    );
    // libdiscid's freedb id sums tracks from 1. A table of contents whose first audio track is
    // above 1 doesn't carry the data track before it, so only a disc whose audio starts at 1 is
    // compared; the MusicBrainz id and the lookup string are compared for every one.
    let freedb = lines.next();
    if toc.first == 1 {
        assert_eq!(
            freedb,
            Some(format!("freedb {}", toc.cddb_id()).as_str()),
            "{toc:?}"
        );
    }
    assert_eq!(
        lines.next(),
        Some(format!("toc {}", toc.lookup_string().replace('+', " ")).as_str()),
        "{toc:?}"
    );
}

/// Three tracks of tone; the second has a one-second pregap. 1025 sectors in all.
fn disc_bin() -> Vec<u8> {
    [
        tone(0, 300, 440.0),
        tone(300, 475, 550.0),
        tone(775, 250, 660.0),
    ]
    .concat()
}

const CUE: &str = r#"REM A disc made for the tests
TITLE "Disc Title"
PERFORMER "Disc Performer"
SONGWRITER "Disc Writer"
FILE "disc.bin" BINARY
  TRACK 01 AUDIO
    TITLE "First"
    PERFORMER "One Performer"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Second"
    SONGWRITER "Two Writer"
    INDEX 00 00:04:00
    INDEX 01 00:05:00
  TRACK 03 AUDIO
    TITLE "Third"
    INDEX 01 00:10:25
"#;

/// The same disc as a cdrdao table of contents.
/// As cdrdao writes a TOC file: one field to a line, which libcdio's reader needs (it reads the
/// first word of each line), and the language map on one line, which it skips.
const TOC: &str = r#"CD_DA
CD_TEXT {
  LANGUAGE_MAP { 0 : EN }
  LANGUAGE 0 {
    TITLE "Disc Title"
    PERFORMER "Disc Performer"
    SONGWRITER "Disc Writer"
  }
}
TRACK AUDIO
CD_TEXT {
  LANGUAGE 0 {
    TITLE "First"
    PERFORMER "One Performer"
  }
}
FILE "disc.bin" 00:00:00 00:04:00
TRACK AUDIO
CD_TEXT {
  LANGUAGE 0 {
    TITLE "Second"
    SONGWRITER "Two Writer"
  }
}
FILE "disc.bin" 00:04:00 00:06:25
START 00:01:00
TRACK AUDIO
CD_TEXT {
  LANGUAGE 0 {
    TITLE "Third"
  }
}
FILE "disc.bin" 00:10:25 00:03:25
"#;

#[test]
fn a_cue_sheet_reads_and_rips_as_libcdio_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "disc.bin", &disc_bin());
    let cue = write(dir.path(), "disc.cue", CUE.as_bytes());
    let d = same_toc(&cue);
    assert_eq!(d.tracks.len(), 3);
    same_rip(&cue, &d);
    same_ids(&d.toc());
}

#[test]
fn a_cdrdao_toc_reads_and_rips_as_libcdio_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "disc.bin", &disc_bin());
    let toc = write(dir.path(), "disc.toc", TOC.as_bytes());
    let d = same_toc(&toc);
    assert_eq!(d.tracks.len(), 3);
    same_rip(&toc, &d);
    same_ids(&d.toc());
}

/// CD-TEXT as a disc carries it: one block in ISO 8859-1, each pack naming the track its first
/// character belongs to and how far into that string it starts, then the size information packs
/// (0x8f) that say how many packs of each kind there are.
fn cd_text(kinds: &[(u8, &[&str])], last_track: u8) -> Vec<u8> {
    fn pack(kind: u8, track: u8, seq: u8, pos: u8, data: &[u8]) -> [u8; 18] {
        let mut p = [0u8; 18];
        p[..4].copy_from_slice(&[kind, track, seq, pos.min(15)]);
        p[4..4 + data.len()].copy_from_slice(data);
        let crc = !crate::cdtext::crc_ccitt(&p[..16]);
        p[16..].copy_from_slice(&crc.to_be_bytes());
        p
    }
    let (mut out, mut seq, mut counts) = (Vec::new(), 0u8, [0u8; 16]);
    for (kind, strs) in kinds {
        // Each byte, with the track it belongs to and how far into its string it is.
        let mut bytes = Vec::new();
        for (track, s) in strs.iter().enumerate() {
            for (at, b) in s.bytes().chain([0]).enumerate() {
                bytes.push((b, track as u8, at as u8));
            }
        }
        for chunk in bytes.chunks(12) {
            let data: Vec<u8> = chunk.iter().map(|c| c.0).collect();
            out.extend_from_slice(&pack(*kind, chunk[0].1, seq, chunk[0].2, &data));
            counts[usize::from(kind - 0x80)] += 1;
            seq += 1;
        }
    }
    counts[15] = 3;
    let mut info = [0u8; 36];
    info[..4].copy_from_slice(&[0, 1, last_track, 0]);
    info[4..20].copy_from_slice(&counts);
    info[20] = seq + 2; // the last pack's number in block 0
    info[28] = 0x09; // English
    for (k, data) in info.chunks(12).enumerate() {
        out.extend_from_slice(&pack(0x8f, k as u8, seq, 0, data));
        seq += 1;
    }
    out
}

/// A Nero disc-at-once image as Nero writes one: track 1's two-second pregap stored before it,
/// track 2 with a one-second pregap, an index 0 and an index 1 for each track, and CD-TEXT.
fn nero_image(pcm: &[u8], v1: bool) -> Vec<u8> {
    const SB: i64 = SECTOR_BYTES;
    let lead = 150 * SB;
    let mut n = NrgBuilder::new([vec![0u8; lead as usize], pcm.to_vec()].concat());
    n.v1 = v1;
    let entries = [
        ce(0x01, 0x00, 0, -150),
        ce(0x01, 0x01, 0, -150),
        ce(0x01, 0x01, 1, 0),
        ce(0x01, 0x02, 0, 300),
        ce(0x01, 0x02, 1, 375),
        ce(0x01, 0xaa, 1, 800),
    ];
    let tracks = [
        dt("", 2352, 7, 0, lead, lead + 300 * SB),
        dt(
            "",
            2352,
            7,
            lead + 300 * SB,
            lead + 375 * SB,
            lead + 800 * SB,
        ),
    ];
    if v1 {
        n.chunk("CUES", &cues(&entries))
            .chunk("DAOI", &dao(false, "", 1, 2, &tracks));
    } else {
        n.chunk("CUEX", &cuex(&entries))
            .chunk("DAOX", &dao(true, "", 1, 2, &tracks));
    }
    let packs = cd_text(
        &[
            (0x80, &["Disc Title", "First", "Second"]),
            (0x81, &["Disc Performer", "One Performer", "Two Performer"]),
        ],
        2,
    );
    n.chunk("CDTX", &packs)
        .chunk("SINF", &[0, 0, 0, 2])
        .chunk("MTYP", &[0, 0, 0, 1]);
    n.bytes()
}

/// libcdio reads Nero's second layout (CUEX, DAOX). Its reader of the first (CUES) takes each
/// address's MSF bytes as a sector number, and says so itself ("untested (i.e. probably wrong) CUE
/// MSF code"), so the first layout is checked against the second as read here.
#[test]
fn an_nrg_reads_and_rips_as_libcdio_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = tone(0, 800, 440.0);
    let nrg = write(dir.path(), "disc.nrg", &nero_image(&pcm, false));
    let d = same_toc(&nrg);
    assert_eq!(d.tracks.len(), 2);
    same_rip(&nrg, &d);
    same_ids(&d.toc());
    let old = write(dir.path(), "old.nrg", &nero_image(&pcm, true));
    let o = open_arc(&old);
    assert_eq!(o.toc(), d.toc(), "the first layout reads as the second");
    assert_eq!(our_text(&o), our_text(&d));
    for t in 1..=2 {
        assert_eq!(
            read_all(&Stream::track(o.clone(), t).unwrap()),
            read_all(&Stream::track(d.clone(), t).unwrap())
        );
    }
}

/// The FLAC written here decodes with the reference decoder to the exact samples, and passes its
/// own check.
#[test]
fn flac_written_here_decodes_with_the_flac_tool() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "disc.bin", &disc_bin());
    let d = open_arc(&write(dir.path(), "disc.cue", CUE.as_bytes()));
    for t in d.audio_tracks() {
        let s = Stream::track(d.clone(), t.number).unwrap();
        let flac = dir.path().join(format!("{}.flac", t.number));
        let mut f = std::fs::File::create(&flac).unwrap();
        s.write_flac(&mut f, 0).unwrap();
        drop(f);
        run(Command::new("flac").args(["--silent", "--test"]).arg(&flac));
        let raw = dir.path().join(format!("{}.raw", t.number));
        run(Command::new("flac")
            .args([
                "--silent",
                "--decode",
                "--force-raw-format",
                "--endian=little",
                "--sign=signed",
                "-o",
            ])
            .arg(&raw)
            .arg(&flac));
        assert!(
            std::fs::read(&raw).unwrap() == read_all(&s),
            "track {}",
            t.number
        );
    }
}

/// FLAC from the reference encoder, at its fastest and its smallest, plays here to the exact
/// samples, track by track, from a cue sheet that names it.
#[test]
fn flac_from_the_flac_tool_reads_here() {
    let bin = disc_bin();
    for level in ["-0", "-8"] {
        let dir = tempfile::tempdir().unwrap();
        let raw = write(dir.path(), "disc.raw", &bin);
        run(Command::new("flac")
            .args([
                "--silent",
                level,
                "--force-raw-format",
                "--endian=little",
                "--sign=signed",
            ])
            .args(["--channels=2", "--bps=16", "--sample-rate=44100", "-o"])
            .arg(dir.path().join("disc.flac"))
            .arg(&raw));
        let cue = CUE.replace(r#"FILE "disc.bin" BINARY"#, r#"FILE "disc.flac" WAVE"#);
        let d = open_arc(&write(dir.path(), "disc.cue", cue.as_bytes()));
        for t in d.audio_tracks() {
            let at = (t.start * SECTOR_BYTES) as usize;
            let want = &bin[at..at + (t.sectors() * SECTOR_BYTES) as usize];
            assert!(
                read_all(&Stream::track(d.clone(), t.number).unwrap()) == want,
                "{level}: track {}",
                t.number
            );
        }
    }
}

/// Disc ids for tables of contents a made-up image would rarely have: one track, 99 tracks, a first
/// track above 1, and a long disc.
#[test]
fn disc_ids_match_libdiscid() {
    let toc = |first: i64, last: i64, lead_out: i64, step: i64| Toc {
        first,
        last,
        lead_out,
        offsets: (0..=last - first).map(|i| 150 + i * step).collect(),
    };
    for t in [
        toc(1, 1, 150 + 20_000, 0),
        toc(1, 99, 150 + 99 * 3_000 + 1, 3_000),
        toc(2, 12, 150 + 11 * 20_000 + 7, 20_000),
        toc(1, 20, 150 + 20 * 17_999, 17_999),
    ] {
        same_ids(&t);
    }
}
