// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! CloneCD images: sections, entries, CD-TEXT, sessions and the image file beside the sheet.

use super::tocfile::{
    check_layout, fmt_has_warning, fmt_make_packs, fmt_open, fmt_tone, fmt_write, whole_disc,
};
use crate::{Index, LEAD_IN, SECTOR_BYTES, SESSION_GAP, error::ErrorKind};

/// Writes one `[Entry n]` section.
pub(crate) fn ccd_entry_text(n: i64, session: i64, point: i64, control: i64, plba: i64) -> String {
    format!(
        "[Entry {n}]\nSession={session}\nPoint=0x{point:02x}\nADR=0x01\nControl=0x{control:02x}\nTrackNo=0\nAMin=0\nASec=0\nAFrame=0\nALBA=-150\nZero=0\nPMin={}\nPSec={}\nPFrame={}\nPLBA={plba}\n",
        (plba + 150) / 4500,
        (plba + 150) / 75 % 60,
        (plba + 150) % 75
    )
}

fn hex_packs(packs: &[u8]) -> String {
    let mut b = format!("[CDText]\nEntries={}\n", packs.len() / 18);
    for (i, p) in packs.chunks_exact(18).enumerate() {
        let hex: Vec<String> = p.iter().map(|x| format!("{x:02x}")).collect();
        b.push_str(&format!("Entry {i}={}\n", hex.join(" ")));
    }
    b
}

#[test]
fn open_ccd() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 800, 440.0);
    fmt_write(dir.path(), "x.img", &pcm);
    let e = ccd_entry_text;
    let packs = [
        fmt_make_packs(0x80, &["CCD Disc", "First", "Second", "Third"]),
        fmt_make_packs(0x81, &["An Artist", "A", "B", "C"]),
    ]
    .concat();
    let sheet = format!(
        "[CloneCD]\r\nVersion=3\r\n\r\n[Disc]\r\nTocEntries=6\r\nSessions=1\r\nDataTracksScrambled=0\r\nCDTextLength=0\r\nCatalog=1234567890123\r\n\r\n[Session 1]\r\nPreGapMode=0\r\n\r\n{}{}{}{}{}{}[TRACK 1]\nMODE=0\nINDEX 1=0\n[TRACK 2]\nMODE=0\nINDEX 0=225\nINDEX 1=300\nINDEX 2=450\n[TRACK 3]\nMODE=0\nINDEX 1=600\n{}",
        e(0, 1, 0xa0, 0x00, 4350),
        e(1, 1, 0xa1, 0x00, 13350),
        e(2, 1, 0xa2, 0x00, 800),
        e(3, 1, 0x01, 0x02, 0),
        e(4, 1, 0x02, 0x01, 300),
        e(5, 1, 0x03, 0x08, 600),
        hex_packs(&packs)
    );
    let d = fmt_open(&fmt_write(dir.path(), "x.ccd", sheet.as_bytes())).unwrap();
    assert!(
        d.format == "ccd" && d.catalog == "1234567890123" && d.sessions == 1,
        "disc = {d:?}"
    );
    check_layout(&d, &[[0, 0, 225], [225, 300, 600], [600, 600, 800]]);
    let (one, two, three) = (&d.tracks[0], &d.tracks[1], &d.tracks[2]);
    assert!(
        one.copy_allowed
            && !one.pre_emphasis
            && !one.four_channel
            && two.pre_emphasis
            && !two.copy_allowed
            && three.four_channel,
        "flags = {:?}",
        d.tracks
    );
    assert_eq!(
        two.indexes,
        vec![Index {
            number: 2,
            lba: 450
        }]
    );
    assert!(
        d.text.title == "CCD Disc"
            && d.text.performer == "An Artist"
            && one.text.title == "First"
            && three.text.performer == "C",
        "text = {:?}, {:?}",
        d.text,
        d.tracks
    );
    assert!(
        whole_disc(&d) == pcm,
        "the whole-disc stream differs from the image"
    );
}

/// Opening the .img finds the sheet beside it.
#[test]
fn ccd_through_img() {
    let dir = tempfile::tempdir().unwrap();
    fmt_write(dir.path(), "x.img", &fmt_tone(0, 300, 440.0));
    fmt_write(
        dir.path(),
        "x.ccd",
        (ccd_entry_text(0, 1, 1, 0, 0) + &ccd_entry_text(1, 1, 0xa2, 0, 300)).as_bytes(),
    );
    let d = fmt_open(&dir.path().join("x.img")).unwrap();
    assert_eq!(d.format, "ccd");
}

/// A .bin does when there's no .img, and minutes and seconds stand in for PLBA.
#[test]
fn ccd_bin_and_msf() {
    let dir = tempfile::tempdir().unwrap();
    fmt_write(dir.path(), "x.bin", &fmt_tone(0, 400, 440.0));
    let sheet = "[Entry 0]
Point=0x01
ADR=1
Control=0
PMin=0
PSec=2
PFrame=0
[Entry 1]
Point=2
Control=0
PMin=0
PSec=4
PFrame=0
[Entry 2]
Point=0xA2
PMin=0
PSec=7
PFrame=25
";
    let d = fmt_open(&fmt_write(dir.path(), "x.ccd", sheet.as_bytes())).unwrap();
    check_layout(&d, &[[0, 0, 150], [150, 150, 400]]);
}

#[test]
fn ccd_mixed_mode_with_scrambled_data() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 400, 440.0);
    let data = [1u8, 2, 3, 4].repeat(200 * SECTOR_BYTES as usize / 4);
    fmt_write(dir.path(), "x.img", &[data, pcm.clone()].concat());
    let sheet = format!(
        "[Disc]\nDataTracksScrambled=1\n{}{}{}[TRACK 1]\nMODE=2\n",
        ccd_entry_text(0, 1, 1, 0x04, 0),
        ccd_entry_text(1, 1, 2, 0x00, 200),
        ccd_entry_text(2, 1, 0xa2, 0, 600)
    );
    let d = fmt_open(&fmt_write(dir.path(), "x.ccd", sheet.as_bytes())).unwrap();
    check_layout(&d, &[[0, 0, 200], [200, 200, 600]]);
    assert!(
        !d.tracks[0].audio && d.tracks[0].mode == "MODE2/2352" && d.tracks[1].audio,
        "tracks = {:?}",
        d.tracks
    );
    assert!(
        whole_disc(&d) == pcm,
        "audio should be untouched and the data track left out"
    );
}

/// A CD-Extra's data session sits after a gap in LBAs, whether or not the dump kept that gap in
/// the file. The audio plays either way, and the data track is listed.
#[test]
fn ccd_extra() {
    const AUDIO: i64 = 500;
    const DATA: i64 = 100;
    const SECOND: i64 = 500 + SESSION_GAP;
    let pcm = fmt_tone(0, AUDIO as usize, 440.0);
    let sheet = format!(
        "[Disc]\nSessions=2\n{}{}{}{}{}",
        ccd_entry_text(0, 1, 1, 0x00, 0),
        ccd_entry_text(1, 1, 2, 0x00, 300),
        ccd_entry_text(2, 1, 0xa2, 0, AUDIO),
        ccd_entry_text(3, 2, 3, 0x04, SECOND),
        ccd_entry_text(4, 2, 0xa2, 0x04, SECOND + DATA)
    );
    let data_bytes = [9u8, 8, 7, 6].repeat(DATA as usize * SECTOR_BYTES as usize / 4);
    let images: [(&str, Vec<u8>); 3] = [
        (
            "without the gap",
            [pcm.clone(), data_bytes.clone()].concat(),
        ),
        (
            "with the gap",
            [
                pcm.clone(),
                vec![0u8; SESSION_GAP as usize * SECTOR_BYTES as usize],
                data_bytes,
            ]
            .concat(),
        ),
        ("data cut off", pcm.clone()),
    ];
    for (name, image) in images {
        let dir = tempfile::tempdir().unwrap();
        fmt_write(dir.path(), "x.img", &image);
        let d = fmt_open(&fmt_write(dir.path(), "x.ccd", sheet.as_bytes())).unwrap();
        assert_eq!(d.sessions, 2, "{name}");
        check_layout(
            &d,
            &[
                [0, 0, 300],
                [300, 300, AUDIO],
                [SECOND, SECOND, SECOND + DATA],
            ],
        );
        assert!(
            !d.tracks[2].audio && d.tracks[2].session == 2 && fmt_has_warning(&d, "data-track"),
            "{name}: track 3 = {:?}, warnings = {:?}",
            d.tracks[2],
            d.warnings
        );
        assert!(whole_disc(&d) == pcm, "{name}: the audio session differs");
        let toc = d.toc();
        assert!(
            toc.last == 2 && toc.lead_out == AUDIO + LEAD_IN,
            "{name}: toc = {toc:?}"
        );
    }
}

/// Audio in a second session is found at the right place in both kinds of dump.
#[test]
fn ccd_second_session_audio() {
    const FIRST: i64 = 300;
    const SECOND: i64 = 200;
    const LBA2: i64 = 300 + SESSION_GAP;
    let (a, b) = (
        fmt_tone(0, FIRST as usize, 440.0),
        fmt_tone(0, SECOND as usize, 880.0),
    );
    let sheet = ccd_entry_text(0, 1, 1, 0, 0)
        + &ccd_entry_text(1, 1, 0xa2, 0, FIRST)
        + &ccd_entry_text(2, 2, 2, 0, LBA2)
        + &ccd_entry_text(3, 2, 0xa2, 0, LBA2 + SECOND);
    let images: [(&str, Vec<u8>); 2] = [
        ("gapless", [a.clone(), b.clone()].concat()),
        (
            "gap",
            [
                a.clone(),
                vec![0u8; SESSION_GAP as usize * SECTOR_BYTES as usize],
                b.clone(),
            ]
            .concat(),
        ),
    ];
    for (name, image) in images {
        let dir = tempfile::tempdir().unwrap();
        fmt_write(dir.path(), "x.img", &image);
        let d = fmt_open(&fmt_write(dir.path(), "x.ccd", sheet.as_bytes())).unwrap();
        assert!(
            whole_disc(&d) == [a.clone(), b.clone()].concat(),
            "{name}: the second session is in the wrong place"
        );
    }
}

#[test]
fn ccd_damage() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 300, 440.0);
    fmt_write(dir.path(), "x.img", &pcm);
    let three = ccd_entry_text(0, 1, 1, 0, 0)
        + &ccd_entry_text(1, 1, 2, 0, 200)
        + &ccd_entry_text(2, 1, 3, 0, 500)
        + &ccd_entry_text(3, 1, 0xa2, 0, 800);

    // An image shorter than its table of contents.
    let d = fmt_open(&fmt_write(dir.path(), "x.ccd", three.as_bytes())).unwrap();
    check_layout(&d, &[[0, 0, 200], [200, 200, 300]]);
    assert!(
        fmt_has_warning(&d, "truncated-tracks") && fmt_has_warning(&d, "truncated"),
        "warnings = {:?}",
        d.warnings
    );

    // Bad entries cost only themselves.
    let bad = fmt_write(
        dir.path(),
        "bad.ccd",
        b"[Entry 0]
Point=fish
PLBA=0
[Entry 1]
Point=0x01
Control=0
PLBA=0
[Entry 2]
Point=0x02
PLBA=99999999
[Entry 3]
Point=0x03
PLBA=-150
[Entry 4]
Point=0x04
PMin=500
PSec=500
PFrame=500
[Entry 5]
Point=0x05
ADR=0x05
PLBA=100
[Entry 6]
Point=0x63
PLBA=100
[Entry 7]
Point=0xff
PLBA=100
[Entry 8]
Point=0x01
PLBA=200
[TRACK 999]
MODE=7
INDEX 1=5
[TRACK 1]
INDEX 2=99999999
INDEX 0=-5
[CDText]
Entries=2
Entry 0=not hex at all
Entry 1=80
",
    );
    fmt_write(dir.path(), "bad.img", &pcm);
    let d = fmt_open(&bad).unwrap();
    check_layout(&d, &[[0, 0, 100], [100, 100, 300]]);
    assert!(
        d.tracks[1].number == 99
            && fmt_has_warning(&d, "bad-tracks")
            && fmt_has_warning(&d, "cdtext-damaged"),
        "disc = {d:?}"
    );

    // Nothing usable.
    let nothing: [(&str, &[u8]); 3] = [
        ("empty.ccd", b""),
        ("words.ccd", b"[CloneCD]\nVersion=3\n"),
        ("noise.ccd", b"\x00\xff[[[[=]]]\n=\n[Entry\n"),
    ];
    for (name, sheet) in nothing {
        fmt_write(
            dir.path(),
            &format!("{}.img", name.trim_end_matches(".ccd")),
            &pcm,
        );
        let e = fmt_open(&fmt_write(dir.path(), name, sheet)).unwrap_err();
        assert!(e.kind() == ErrorKind::NotCd, "{name}: err = {e}");
    }
    assert!(
        fmt_open(&fmt_write(dir.path(), "alone.ccd", three.as_bytes())).is_err(),
        "a sheet with no image beside it should be an error"
    );
    fmt_write(dir.path(), "e.img", b"");
    assert!(
        fmt_open(&fmt_write(dir.path(), "e.ccd", three.as_bytes())).is_err(),
        "an empty image should be an error"
    );
    fmt_write(dir.path(), "data.img", &pcm);
    let e = fmt_open(&fmt_write(
        dir.path(),
        "data.ccd",
        ccd_entry_text(0, 1, 1, 4, 0).as_bytes(),
    ))
    .unwrap_err();
    assert!(e.kind() == ErrorKind::NoAudio, "err = {e}");
}
