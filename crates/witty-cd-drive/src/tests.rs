// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The helper as a program would use it, with libcdio reading a CD image as if it were a drive (its
//! own image drivers): no drive is needed. `a_real_drive` reads the drive `WITTY_CD_DRIVE_TEST`
//! names, on a machine that has one.

use super::libcdio::{Libcdio, toc};
use std::path::Path;
use witty_disc_drive::{Backend, PROTECTION_UNKNOWN, SECTOR_BYTES, codes, flags};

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
    // The same in pieces, each going on where the last one stopped, then after a jump back.
    let mut pieces = Vec::new();
    for from in (0..400).step_by(40) {
        let s = b.read(from, 40, true).unwrap();
        assert_eq!(s.flags, vec![0; 40]);
        pieces.extend(s.bytes);
    }
    assert!(pieces == sure.bytes, "joined exactly");
    let back = b.read(100, 5, true).unwrap();
    assert_eq!(back.bytes, pcm[100 * SECTOR_BYTES..105 * SECTOR_BYTES]);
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

/// A data CD of `sectors` Mode 1 sectors as a cue and its raw (2352-byte) image, and the user data
/// it holds: sync, header (address and mode 1), 2048 bytes, and room for EDC and ECC.
fn data_disc(dir: &Path, sectors: u32) -> (String, Vec<u8>) {
    let (mut raw, mut data) = (Vec::new(), Vec::new());
    for lsn in 0..sectors {
        let lba = lsn + 150;
        let bcd = |v: u32| (((v / 10) << 4) | (v % 10)) as u8;
        raw.extend_from_slice(&[
            0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0,
        ]);
        raw.extend_from_slice(&[bcd(lba / 4500), bcd(lba / 75 % 60), bcd(lba % 75), 1]);
        let user: Vec<u8> = (0..2048u32).map(|i| ((lsn * 7 + i) % 253) as u8).collect();
        raw.extend_from_slice(&user);
        raw.extend_from_slice(&[0; 288]);
        data.extend_from_slice(&user);
    }
    std::fs::write(dir.join("data.bin"), &raw).unwrap();
    std::fs::write(
        dir.join("data.cue"),
        "FILE \"data.bin\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n",
    )
    .unwrap();
    (dir.join("data.cue").to_string_lossy().into_owned(), data)
}

/// A data disc's size is its sectors' user data exactly (libcdio's last LSN is the lead-out, not
/// the last sector), and reads anywhere in it, an unaligned tail too, are its bytes.
#[test]
fn a_data_disc_is_its_user_data_to_the_last_byte() {
    let dir = tempfile::tempdir().unwrap();
    let (cue, data) = data_disc(dir.path(), 300);
    let mut b = Libcdio::new();
    let size = b.size(&cue).unwrap();
    assert_eq!(size, data.len() as u64, "300 sectors of 2048 bytes");
    let mut all = Vec::new();
    let mut at = 0u64;
    while at < size {
        let n = (size - at).min(100_000) as u32;
        all.extend(b.read_data(at, n).unwrap());
        at += u64::from(n);
    }
    assert!(all == data, "the whole disc, read in unaligned pieces");
    assert_eq!(
        b.read_data(size - 5, 5).unwrap(),
        &data[data.len() - 5..],
        "its last bytes"
    );
    assert_eq!(
        b.read_data(2047, 2).unwrap(),
        &data[2047..2049],
        "across a sector"
    );
    b.close();
    assert_eq!(b.read_data(0, 1).unwrap_err().code(), Some(codes::NOT_OPEN));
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
