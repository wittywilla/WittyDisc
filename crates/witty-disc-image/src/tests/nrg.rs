// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Nero images: footers, chunks, cues, tracks and CD-TEXT.

use super::tocfile::{
    check_layout, fmt_has_warning, fmt_make_packs, fmt_open, fmt_tone, fmt_write, whole_disc,
};
use crate::{
    Index, LEAD_IN, MAX_SHEET, SECTOR_BYTES, SESSION_GAP, error::ErrorKind, nrg::NRG_DAO_HEADER,
};

/// The graphics command of a CD+G packet.
const GRAPHICS_COMMAND: u8 = 0x09;
const SB: i64 = SECTOR_BYTES;

/// Writes a Nero image: sectors, then a chain of chunks, then a footer.
#[derive(Default, Clone)]
pub(crate) struct NrgBuilder {
    pub(crate) sectors: Vec<u8>,
    pub(crate) chunks: Vec<u8>,
    pub(crate) v1: bool,
}

impl NrgBuilder {
    pub(crate) fn new(sectors: Vec<u8>) -> Self {
        Self {
            sectors,
            ..Self::default()
        }
    }

    pub(crate) fn chunk(&mut self, id: &str, b: &[u8]) -> &mut Self {
        self.chunks.extend_from_slice(id.as_bytes());
        self.chunks
            .extend_from_slice(&(b.len() as u32).to_be_bytes());
        self.chunks.extend_from_slice(b);
        self
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        let mut out = self.sectors.clone();
        out.extend_from_slice(&self.chunks);
        out.extend_from_slice(b"END!\x00\x00\x00\x00");
        if self.v1 {
            out.extend_from_slice(b"NERO");
            out.extend_from_slice(&(self.sectors.len() as u32).to_be_bytes());
        } else {
            out.extend_from_slice(b"NER5");
            out.extend_from_slice(&(self.sectors.len() as u64).to_be_bytes());
        }
        out
    }
}

#[derive(Clone, Copy)]
pub(crate) struct NrgCueEntry {
    pub(crate) mode: u8,
    pub(crate) track: u8,
    pub(crate) index: u8,
    pub(crate) lba: i32,
}

pub(crate) fn ce(mode: u8, track: u8, index: u8, lba: i32) -> NrgCueEntry {
    NrgCueEntry {
        mode,
        track,
        index,
        lba,
    }
}

pub(crate) fn cuex(entries: &[NrgCueEntry]) -> Vec<u8> {
    let mut b = Vec::new();
    for e in entries {
        b.extend_from_slice(&[e.mode, e.track, e.index, 0]);
        b.extend_from_slice(&e.lba.to_be_bytes());
    }
    b
}

fn to_bcd(v: i64) -> u8 {
    ((v / 10) << 4 | v % 10) as u8
}

pub(crate) fn cues(entries: &[NrgCueEntry]) -> Vec<u8> {
    let mut b = Vec::new();
    for e in entries {
        let at = i64::from(e.lba) + LEAD_IN;
        b.extend_from_slice(&[
            e.mode,
            e.track,
            e.index,
            0,
            0,
            to_bcd(at / 4500),
            to_bcd(at / 75 % 60),
            to_bcd(at % 75),
        ]);
    }
    b
}

#[derive(Clone)]
pub(crate) struct NrgDaoTrack {
    pub(crate) isrc: &'static str,
    pub(crate) stride: u16,
    pub(crate) mode: u8,
    pub(crate) i0: i64,
    pub(crate) i1: i64,
    pub(crate) e: i64,
}

pub(crate) fn dt(
    isrc: &'static str,
    stride: u16,
    mode: u8,
    i0: i64,
    i1: i64,
    e: i64,
) -> NrgDaoTrack {
    NrgDaoTrack {
        isrc,
        stride,
        mode,
        i0,
        i1,
        e,
    }
}

/// `s` as exactly `n` bytes: cut, or padded with zeros.
fn fixed(s: &str, n: usize) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.resize(n, 0);
    v
}

pub(crate) fn dao(wide: bool, upc: &str, first: u8, last: u8, tracks: &[NrgDaoTrack]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&fixed(upc, 13));
    b.extend_from_slice(&[0, 0, 0, first, last]);
    for t in tracks {
        b.extend_from_slice(&fixed(t.isrc, 12));
        b.extend_from_slice(&t.stride.to_be_bytes());
        b.extend_from_slice(&[t.mode, 0, 0, 0]);
        for v in [t.i0, t.i1, t.e] {
            if wide {
                b.extend_from_slice(&v.to_be_bytes());
            } else {
                b.extend_from_slice(&(v as i32).to_be_bytes());
            }
        }
    }
    b
}

/// A disc-at-once image of 800 sectors in two tracks, with track 1's usual pregap stored in the
/// file and track 2's pregap in track 1's sectors.
pub(crate) fn nrg_disc_image(pcm: &[u8], v1: bool) -> Vec<u8> {
    let lead = 150 * SB;
    let sectors = [vec![0u8; lead as usize], pcm.to_vec()].concat();
    let mut n = NrgBuilder {
        sectors,
        v1,
        ..NrgBuilder::default()
    };
    let entries = [
        ce(0x01, 0x00, 0, -150),
        ce(0x21, 0x01, 0, -150),
        ce(0x21, 0x01, 1, 0),
        ce(0x11, 0x02, 0, 300),
        ce(0x11, 0x02, 1, 450),
        ce(0x11, 0x02, 2, 600),
        ce(0x01, 0xaa, 1, 800),
    ];
    let tracks = [
        dt("USTST2600001", 2352, 7, 0, lead, lead + 300 * SB),
        dt(
            "USTST2600002",
            2352,
            7,
            lead + 300 * SB,
            lead + 450 * SB,
            lead + 800 * SB,
        ),
    ];
    if v1 {
        n.chunk("CUES", &cues(&entries))
            .chunk("DAOI", &dao(false, "1234567890123", 1, 2, &tracks));
    } else {
        n.chunk("CUEX", &cuex(&entries))
            .chunk("DAOX", &dao(true, "1234567890123", 1, 2, &tracks));
    }
    let packs = [
        fmt_make_packs(0x80, &["Nero Disc", "First", "Second"]),
        fmt_make_packs(0x81, &["An Artist", "A", "B"]),
    ]
    .concat();
    n.chunk("CDTX", &packs);
    n.chunk("SINF", &[0, 0, 0, 2]);
    n.chunk("MTYP", &[0, 0, 0, 1]);
    n.bytes()
}

#[test]
fn open_nrg() {
    let pcm = fmt_tone(0, 800, 440.0);
    for (name, v1) in [("v1", true), ("v2", false)] {
        let dir = tempfile::tempdir().unwrap();
        let d = fmt_open(&fmt_write(dir.path(), "x.nrg", &nrg_disc_image(&pcm, v1))).unwrap();
        assert!(
            d.format == "nrg" && d.catalog == "1234567890123" && d.sessions == 1,
            "{name}: disc = {d:?}"
        );
        check_layout(&d, &[[0, 0, 300], [300, 450, 800]]);
        let (one, two) = (&d.tracks[0], &d.tracks[1]);
        assert!(
            one.copy_allowed
                && !one.pre_emphasis
                && two.pre_emphasis
                && !two.copy_allowed
                && one.isrc == "USTST2600001"
                && two.isrc == "USTST2600002",
            "{name}: tracks = {:?}",
            d.tracks
        );
        assert_eq!(
            two.indexes,
            vec![Index {
                number: 2,
                lba: 600
            }],
            "{name}"
        );
        assert!(
            d.text.title == "Nero Disc" && one.text.title == "First" && two.text.performer == "B",
            "{name}: text = {:?}, {:?}",
            d.text,
            d.tracks
        );
        assert!(
            whole_disc(&d) == pcm,
            "{name}: the whole-disc stream differs from the image"
        );
    }
}

/// Track numbers past 9 are written in BCD by most, and as plain numbers by some.
#[test]
fn nrg_track_numbers_over_nine() {
    let pcm = fmt_tone(0, 480, 440.0);
    let (mut bcd, mut plain, mut tracks) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..12i64 {
        let (n, lba) = (i + 1, i * 40);
        bcd.push(ce(0x01, to_bcd(n), 1, lba as i32));
        plain.push(ce(0x01, n as u8, 1, lba as i32));
        tracks.push(dt("", 2352, 7, lba * SB, lba * SB, (lba + 40) * SB));
    }
    bcd.push(ce(0x01, 0xaa, 1, 480));
    plain.push(ce(0x01, 0xaa, 1, 480));
    for (name, entries) in [("bcd", bcd), ("plain", plain)] {
        let dir = tempfile::tempdir().unwrap();
        let mut n = NrgBuilder::new(pcm.clone());
        n.chunk("CUEX", &cuex(&entries))
            .chunk("DAOX", &dao(true, "", 1, 12, &tracks));
        let d = fmt_open(&fmt_write(dir.path(), "x.nrg", &n.bytes())).unwrap();
        assert!(
            d.tracks.len() == 12
                && d.tracks[11].number == 12
                && d.tracks[11].end == 480
                && d.track(10).map(|t| t.start) == Some(360),
            "{name}: tracks = {:?}",
            d.tracks
        );
    }
}

fn be32s(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_be_bytes()).collect()
}

fn etn2_entry(off: i64, length: i64, mode: u32, lba: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&off.to_be_bytes());
    b.extend_from_slice(&length.to_be_bytes());
    b.extend_from_slice(&mode.to_be_bytes());
    b.extend_from_slice(&lba.to_be_bytes());
    b.extend_from_slice(&0u64.to_be_bytes());
    b
}

/// Track at once: no cue table, so the track table says everything.
#[test]
fn nrg_track_at_once() {
    let pcm = fmt_tone(0, 500, 440.0);
    let first = 200 * SECTOR_BYTES as usize;
    let etnf = |off, length, mode, lba| be32s(&[off, length, mode, lba, 0]);
    let tinf = |off, length, mode| be32s(&[off, length, mode]);
    let (f, r) = (first as u32, (pcm.len() - first) as u32);
    let cases: [(&str, &str, Vec<u8>, i64); 4] = [
        (
            "ETN2 states where tracks are",
            "ETN2",
            [
                etn2_entry(0, first as i64, 7, 0),
                etn2_entry(first as i64, i64::from(r), 7, 350),
            ]
            .concat(),
            350,
        ),
        (
            "ETNF states where tracks are",
            "ETNF",
            [etnf(0, f, 7, 0), etnf(f, r, 7, 350)].concat(),
            350,
        ),
        (
            "ETNF with no real positions",
            "ETNF",
            [etnf(0, f, 7, 0), etnf(f, r, 7, 0)].concat(),
            200,
        ),
        (
            "TINF never says",
            "TINF",
            [tinf(0, f, 7), tinf(f, r, 7)].concat(),
            200,
        ),
    ];
    for (name, id, table, second) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut n = NrgBuilder::new(pcm.clone());
        n.chunk(id, &table);
        let d = fmt_open(&fmt_write(dir.path(), "x.nrg", &n.bytes())).unwrap();
        check_layout(&d, &[[0, 0, 200], [second, second, second + 300]]);
        assert!(
            whole_disc(&d) == pcm,
            "{name}: the whole-disc stream differs from the image"
        );
    }
}

/// A pregap the cue table lists and the file doesn't hold is generated silence.
#[test]
fn nrg_pregap_not_in_file() {
    let pcm = fmt_tone(0, 400, 440.0);
    let mut n = NrgBuilder::new(pcm.clone());
    n.chunk(
        "CUEX",
        &cuex(&[
            ce(1, 1, 0, -150),
            ce(1, 1, 1, 0),
            ce(1, 2, 0, 200),
            ce(1, 2, 1, 350),
            ce(1, 0xaa, 1, 550),
        ]),
    );
    n.chunk(
        "ETN2",
        &[
            etn2_entry(0, 200 * SB, 7, 0),
            etn2_entry(200 * SB, 200 * SB, 7, 350),
        ]
        .concat(),
    );
    let dir = tempfile::tempdir().unwrap();
    let d = fmt_open(&fmt_write(dir.path(), "x.nrg", &n.bytes())).unwrap();
    check_layout(&d, &[[0, 0, 200], [200, 350, 550]]);
    let sb = SB as usize;
    let want = [&pcm[..200 * sb], &vec![0u8; 150 * sb][..], &pcm[200 * sb..]].concat();
    assert!(
        whole_disc(&d) == want,
        "the whole-disc stream differs from the image"
    );
}

/// With no cue table a disc-at-once table's own pregaps set the layout.
#[test]
fn nrg_dao_alone() {
    let pcm = fmt_tone(0, 400, 440.0);
    let lead = 150 * SB;
    let mut n = NrgBuilder::new([vec![0u8; lead as usize], pcm.clone()].concat());
    n.chunk(
        "DAOX",
        &dao(
            true,
            "",
            1,
            2,
            &[
                dt("", 2352, 7, 0, lead, lead + 200 * SB),
                dt(
                    "",
                    2352,
                    7,
                    lead + 200 * SB,
                    lead + 250 * SB,
                    lead + 400 * SB,
                ),
            ],
        ),
    );
    let dir = tempfile::tempdir().unwrap();
    let d = fmt_open(&fmt_write(dir.path(), "x.nrg", &n.bytes())).unwrap();
    check_layout(&d, &[[0, 0, 200], [200, 250, 400]]);
    assert!(
        whole_disc(&d) == pcm,
        "the whole-disc stream differs from the image"
    );
}

/// A CD-Extra: audio with subcode in 2448-byte sectors, then a data session after a gap in small
/// sectors, each with its own tables.
#[test]
fn nrg_extra_with_other_sector_sizes() {
    let pcm = fmt_tone(0, 400, 440.0);
    let mut sectors = Vec::new();
    let mut sub = vec![0u8; 96];
    sub[0] = GRAPHICS_COMMAND;
    for i in 0..400usize {
        sectors.extend_from_slice(&pcm[i * SB as usize..(i + 1) * SB as usize]);
        sectors.extend_from_slice(&sub);
    }
    let audio_end = sectors.len() as i64;
    sectors.extend_from_slice(&vec![0x77u8; 100 * 2048]);
    let mut n = NrgBuilder::new(sectors);
    let second = (400 + SESSION_GAP) as i32;
    n.chunk(
        "CUEX",
        &cuex(&[ce(0x01, 0x01, 1, 0), ce(0x01, 0xaa, 1, 400)]),
    );
    n.chunk(
        "DAOX",
        &dao(true, "", 1, 1, &[dt("", 2448, 0x10, 0, 0, audio_end)]),
    );
    n.chunk(
        "CUEX",
        &cuex(&[ce(0x41, 0x02, 1, second), ce(0x41, 0xaa, 1, second + 100)]),
    );
    n.chunk(
        "DAOX",
        &dao(
            true,
            "",
            2,
            2,
            &[dt(
                "",
                2048,
                0,
                audio_end,
                audio_end,
                audio_end + 100 * 2048,
            )],
        ),
    );
    n.chunk("SINF", &[0, 0, 0, 1]).chunk("SINF", &[0, 0, 0, 1]);
    let dir = tempfile::tempdir().unwrap();
    let d = fmt_open(&fmt_write(dir.path(), "x.nrg", &n.bytes())).unwrap();
    let second = i64::from(second);
    check_layout(&d, &[[0, 0, 400], [second, second, second + 100]]);
    assert!(
        d.sessions == 2
            && !d.tracks[1].audio
            && d.tracks[1].session == 2
            && d.tracks[1].mode == "MODE1/2048"
            && d.tracks[0].mode == "CDG",
        "disc = {d:?}"
    );
    assert!(d.has_graphics, "the subcode's graphics weren't found");
    assert!(
        whole_disc(&d) == pcm,
        "audio with subcode should read as plain audio, and the data track not at all"
    );
    let toc = d.toc();
    assert!(
        toc.last == 1 && toc.lead_out == 400 + LEAD_IN,
        "toc = {toc:?}"
    );
}

#[test]
fn nrg_damage() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let pcm = fmt_tone(0, 300, 440.0);
    let good = nrg_disc_image(&fmt_tone(0, 800, 440.0), false);
    let not_cd = |what: &str, img: &[u8]| {
        let e = fmt_open(&fmt_write(p, "bad.nrg", img)).unwrap_err();
        assert!(e.kind() == ErrorKind::NotCd, "{what}: err = {e}");
    };

    // Cut anywhere, the footer is gone and that is said plainly.
    for size in [0, 3, 8, 11, 12, 1000, good.len() / 2, good.len() - 1] {
        not_cd(&format!("cut to {size} bytes"), &good[..size]);
    }

    let footer = |at: u64| {
        let mut b = vec![0u8; 100];
        b.extend_from_slice(b"NER5");
        b.extend_from_slice(&at.to_be_bytes());
        b
    };
    let plain = |tail: &mut NrgBuilder| tail.bytes();
    let _ = plain;
    let with = |f: &dyn Fn(&mut NrgBuilder)| {
        let mut n = NrgBuilder::new(pcm.clone());
        f(&mut n);
        n.bytes()
    };
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("footer past the end", footer(1 << 62)),
        ("footer at the very top", footer(0xffff_ffff_ffff_ffff)),
        ("footer into itself", footer(104)),
        (
            "v1 footer past the end",
            [vec![0u8; 100], b"NERO".to_vec(), vec![0xff; 4]].concat(),
        ),
        ("chain is only noise", footer(0)),
        (
            "chain with no tables",
            with(&|n| {
                n.chunk("MTYP", &[1, 2, 3, 4]);
            }),
        ),
        (
            "table cut short",
            with(&|n| {
                n.chunk("DAOX", &[1, 2, 3]);
            }),
        ),
        (
            "table with no tracks",
            with(&|n| {
                n.chunk("DAOX", &[0u8; NRG_DAO_HEADER]);
            }),
        ),
        (
            "cue table but no tracks",
            with(&|n| {
                n.chunk("CUEX", &cuex(&[ce(1, 1, 1, 0)]));
            }),
        ),
        (
            "empty cue table",
            with(&|n| {
                n.chunk("CUEX", &[]);
            }),
        ),
    ];
    for (name, img) in &cases {
        not_cd(name, img);
    }

    // Chunks larger than allowed are refused unread, whatever they say they are.
    let mut huge = NrgBuilder::new(pcm.clone());
    huge.chunks.extend_from_slice(b"CDTX");
    huge.chunks
        .extend_from_slice(&(MAX_SHEET as u32 + 1).to_be_bytes());
    not_cd("huge chunk", &huge.bytes());
    let mut long = NrgBuilder::new(pcm.clone());
    long.chunks.extend_from_slice(b"CUEX");
    long.chunks.extend_from_slice(&0xffff_ffffu32.to_be_bytes());
    not_cd("chunk past the end", &long.bytes());

    // A chain that ends badly keeps what came before it.
    let mut ok_then_huge = NrgBuilder::new(pcm.clone());
    ok_then_huge.chunk(
        "DAOX",
        &dao(true, "", 1, 1, &[dt("", 2352, 7, 0, 0, pcm.len() as i64)]),
    );
    ok_then_huge.chunks.extend_from_slice(b"CDTX");
    ok_then_huge
        .chunks
        .extend_from_slice(&0xffff_fff0u32.to_be_bytes());
    let d = fmt_open(&fmt_write(p, "tail.nrg", &ok_then_huge.bytes())).unwrap();
    assert!(
        d.tracks.len() == 1 && fmt_has_warning(&d, "nrg-chain"),
        "disc = {d:?}"
    );

    // Offsets outside the file lose their tracks and nothing else.
    let lim = pcm.len() as i64;
    let mut mixed = NrgBuilder::new(pcm.clone());
    mixed.chunk(
        "DAOX",
        &dao(
            true,
            "",
            1,
            5,
            &[
                dt("", 2352, 7, 0, 0, 100 * SB),
                dt("", 2352, 7, 1 << 60, 1 << 60, (1 << 60) + 1000),
                dt("", 1234, 7, 100 * SB, 100 * SB, 200 * SB),
                dt("", 2352, 7, 200 * SB, 200 * SB, 100 * SB),
                dt("", 2352, 7, -1, -1, -1),
            ],
        ),
    );
    let d = fmt_open(&fmt_write(p, "mixed.nrg", &mixed.bytes())).unwrap();
    check_layout(&d, &[[0, 0, 100]]);
    assert!(
        fmt_has_warning(&d, "bad-tracks"),
        "warnings = {:?}",
        d.warnings
    );

    // An end past the sectors is cut to them, and said to be.
    let mut over = NrgBuilder::new(pcm.clone());
    over.chunk(
        "DAOX",
        &dao(true, "", 1, 1, &[dt("", 2352, 7, 0, 0, lim * 1000)]),
    );
    let d = fmt_open(&fmt_write(p, "over.nrg", &over.bytes())).unwrap();
    check_layout(&d, &[[0, 0, 300]]);
    assert!(
        fmt_has_warning(&d, "truncated"),
        "warnings = {:?}",
        d.warnings
    );

    // A cue table promising more than the file has.
    let mut short = NrgBuilder::new(pcm.clone());
    short.chunk(
        "CUEX",
        &cuex(&[
            ce(1, 1, 1, 0),
            ce(1, 2, 1, 200),
            ce(1, 3, 1, 900),
            ce(1, 0xaa, 1, 999),
        ]),
    );
    short.chunk(
        "DAOX",
        &dao(
            true,
            "",
            1,
            3,
            &[
                dt("", 2352, 7, 0, 0, 200 * SB),
                dt("", 2352, 7, 200 * SB, 200 * SB, 300 * SB),
            ],
        ),
    );
    let d = fmt_open(&fmt_write(p, "short.nrg", &short.bytes())).unwrap();
    check_layout(&d, &[[0, 0, 200], [200, 200, 300]]);
    assert!(
        fmt_has_warning(&d, "bad-tracks") && fmt_has_warning(&d, "truncated"),
        "warnings = {:?}",
        d.warnings
    );

    // Nonsense in a cue table is passed over.
    let mut junk = NrgBuilder::new(pcm.clone());
    junk.chunk(
        "CUEX",
        &cuex(&[
            ce(1, 1, 1, -1_000_000),
            ce(1, 1, 1, 0),
            ce(1, 0x9f, 1, 0),
            ce(1, 2, 200, 0),
            ce(1, 0xaa, 1, 1 << 30),
            ce(1, 0xaa, 1, 300),
        ]),
    );
    junk.chunk("DAOX", &dao(true, "", 1, 1, &[dt("", 2352, 7, 0, 0, lim)]));
    let d = fmt_open(&fmt_write(p, "junk.nrg", &junk.bytes())).unwrap();
    check_layout(&d, &[[0, 0, 300]]);

    // A session table that doesn't add up isn't believed.
    let mut silly = NrgBuilder::new(pcm.clone());
    silly
        .chunk("DAOX", &dao(true, "", 1, 1, &[dt("", 2352, 7, 0, 0, lim)]))
        .chunk("SINF", &[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 9]);
    let d = fmt_open(&fmt_write(p, "silly.nrg", &silly.bytes())).unwrap();
    assert_eq!(d.sessions, 1);

    // Only data.
    let mut data = NrgBuilder::new(pcm.clone());
    data.chunk("DAOX", &dao(true, "", 1, 1, &[dt("", 2048, 0, 0, 0, lim)]));
    let e = fmt_open(&fmt_write(p, "data.nrg", &data.bytes())).unwrap_err();
    assert!(e.kind() == ErrorKind::NoAudio, "err = {e}");
    // A cue table saying audio over sectors too small for it can't be played.
    let mut small = NrgBuilder::new(pcm.clone());
    small
        .chunk("CUEX", &cuex(&[ce(1, 1, 1, 0)]))
        .chunk("DAOX", &dao(true, "", 1, 1, &[dt("", 2048, 7, 0, 0, lim)]));
    let e = fmt_open(&fmt_write(p, "small.nrg", &small.bytes())).unwrap_err();
    assert!(e.kind() == ErrorKind::NoAudio, "err = {e}");
}
