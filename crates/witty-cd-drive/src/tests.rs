// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The helper as a program would use it, with libcdio reading a CD image as if it were a drive (its
//! own image drivers): no drive is needed. `a_real_drive` reads the drive `WITTY_CD_DRIVE_TEST`
//! names, on a machine that has one.

use super::libcdio::{Libcdio, toc};
use std::io::{BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use witty_disc_drive::{Backend, Client, PROTECTION_UNKNOWN, SECTOR_BYTES, Stream, codes, flags};

const SECTORS: [i64; 3] = [300, 450, 225];

/// A three-track audio CD of tones, as a cue sheet with CD-TEXT and its image.
fn disc(dir: &Path) -> (String, Vec<u8>) {
    let mut pcm = Vec::new();
    let mut cue =
        String::from("TITLE \"Made Up\"\nPERFORMER \"The Testers\"\nFILE \"disc.bin\" BINARY\n");
    let mut at = 0i64;
    for (n, (count, freq)) in SECTORS.iter().zip([440.0f64, 550.0, 660.0]).enumerate() {
        for i in at * 588..(at + count) * 588 {
            let v =
                (9000.0 * (2.0 * std::f64::consts::PI * freq * i as f64 / 44100.0).sin()) as i16;
            pcm.extend_from_slice(&v.to_le_bytes());
            pcm.extend_from_slice(&(-v).to_le_bytes());
        }
        cue += &format!(
            "  TRACK {:02} AUDIO\n    TITLE \"Track {}\"\n    INDEX 01 {:02}:{:02}:{:02}\n",
            n + 1,
            n + 1,
            at / 4500,
            at / 75 % 60,
            at % 75
        );
        at += count;
    }
    std::fs::write(dir.join("disc.bin"), &pcm).unwrap();
    std::fs::write(dir.join("disc.cue"), cue).unwrap();
    (dir.join("disc.cue").to_string_lossy().into_owned(), pcm)
}

#[test]
fn an_image_opens_as_a_drive_and_reads_the_same_plain_and_verified() {
    let dir = tempfile::tempdir().unwrap();
    let (cue, pcm) = disc(dir.path());
    let mut b = Libcdio::new();
    let t = b.open(&cue).unwrap();
    let starts: Vec<_> = t
        .tracks
        .iter()
        .map(|t| (t.number, t.start, t.end, t.audio))
        .collect();
    assert_eq!(
        starts,
        [(1, 0, 300, true), (2, 300, 750, true), (3, 750, 975, true)]
    );
    assert_eq!(t.lead_out, 975);
    assert!(
        t.text
            .iter()
            .any(|x| x.track == 0 && x.field == "title" && x.value == "Made Up"),
        "{:?}",
        t.text
    );
    assert!(
        t.text
            .iter()
            .any(|x| x.track == 2 && x.field == "title" && x.value == "Track 2"),
        "{:?}",
        t.text
    );
    let plain = b.read(290, 20, false).unwrap();
    assert_eq!(plain.bytes, pcm[290 * SECTOR_BYTES..310 * SECTOR_BYTES]);
    assert!(plain.flags.is_empty());
    let sure = b.read(0, 400, true).unwrap();
    assert_eq!(
        sure.bytes,
        pcm[..400 * SECTOR_BYTES],
        "paranoia reads what is there"
    );
    assert_eq!(sure.flags, vec![0; 400], "and had nothing to correct");
    let edge = b.read(965, 20, true).unwrap();
    assert_eq!(&edge.bytes[..10 * SECTOR_BYTES], &pcm[965 * SECTOR_BYTES..]);
    assert!(
        edge.bytes[10 * SECTOR_BYTES..].iter().all(|&x| x == 0),
        "past the lead-out is silence"
    );
    assert_eq!(
        b.read(-5, 5, false).unwrap().bytes,
        vec![0; 5 * SECTOR_BYTES],
        "before the disc too"
    );
    assert_eq!(
        b.protection(&cue).unwrap(),
        PROTECTION_UNKNOWN,
        "an image has no copyright descriptor"
    );
    b.close();
    assert_eq!(
        b.read(0, 1, false).unwrap_err().code(),
        Some(codes::NOT_OPEN)
    );
    assert_eq!(
        b.open(&dir.path().join("none.cue").to_string_lossy())
            .unwrap_err()
            .code(),
        Some(codes::NO_DRIVE)
    );
}

#[test]
fn a_track_before_a_data_session_ends_at_the_gap() {
    let (mut start, mut kind) = ([0i32; 100], [0u8; 100]);
    start[1] = 0;
    start[2] = 20000;
    start[0] = 30000;
    kind[1] = 1 | 2;
    let t = toc(1, 2, &start, &kind);
    assert_eq!(
        (t.tracks[0].end, t.tracks[0].pre_emphasis, t.tracks[1].audio),
        (20000 - 11400, true, false)
    );
    assert_eq!(t.tracks[1].end, 30000);
}

#[test]
fn the_program_answers_on_its_stdin_and_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let (cue, pcm) = disc(dir.path());
    let mut child = Command::new(env!("CARGO_BIN_EXE_witty-cd-drive"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let mut c = Client::new(Stream::new(BufReader::new(stdout), stdin));
    let t = c.open(&cue).unwrap();
    assert_eq!(t.tracks.len(), 3);
    let s = c.read(300, 400, true).unwrap();
    assert_eq!(s.bytes, pcm[300 * SECTOR_BYTES..700 * SECTOR_BYTES]);
    assert!(
        s.flags
            .iter()
            .all(|&f| f & (flags::UNSURE | flags::UNREADABLE) == 0)
    );
    c.list().unwrap();
    drop(c);
    assert!(
        child.wait().unwrap().success(),
        "it ends when its stdin does"
    );
    let v = Command::new(env!("CARGO_BIN_EXE_witty-cd-drive"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&v.stdout).starts_with("witty-cd-drive "));
    let mut bad = Command::new(env!("CARGO_BIN_EXE_witty-cd-drive"))
        .arg("x")
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(bad.wait().unwrap().code(), Some(2));
    let _ = std::io::stderr().flush();
}

/// A real drive, with an audio CD in it: `WITTY_CD_DRIVE_TEST=/dev/sr0 cargo test -- --ignored`.
#[test]
#[ignore = "needs a drive with an audio CD in it"]
fn a_real_drive() {
    let Ok(path) = std::env::var("WITTY_CD_DRIVE_TEST") else {
        return;
    };
    let mut b = Libcdio::new();
    let drives = b.list().unwrap();
    assert!(drives.iter().any(|d| d.path == path), "{drives:?}");
    let t = b.open(&path).unwrap();
    let first = t.tracks.iter().find(|t| t.audio).unwrap();
    let a = b.read(first.start, 75, true).unwrap();
    let again = b.read(first.start, 75, true).unwrap();
    assert_eq!(a.bytes, again.bytes, "two verified reads of a second agree");
    assert!(a.flags.iter().all(|&f| f & flags::UNREADABLE == 0));
    b.protection(&path).unwrap();
}
