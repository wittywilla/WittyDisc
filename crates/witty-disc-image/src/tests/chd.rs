// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! CHD images: the codecs, the map, the metadata and what is refused.

use crate::{
    Disc, ErrorKind, SAMPLE_BYTES, SECTOR_BYTES, SECTOR_SAMPLES, Stream,
    bits::FlacBits,
    chd::{Huffman, crc_chd, open_chd},
    fs::{Src, StdFs},
    lzma::LzmaDecoder,
    source::swap16,
};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

pub(crate) const CHD_FRAME_BYTES: usize = SECTOR_BYTES as usize + CHD_SUB_BYTES;
pub(crate) const CHD_SUB_BYTES: usize = 96;
pub(crate) const CHD_HEADER_BYTES: usize = 124;
const CHD_TRACK_PAD: usize = 4;
const SECTORS: usize = SECTOR_BYTES as usize;

/// intTone: generated tones that need no floating point, so they are exact.
pub(crate) fn chd_tone(start: i64, sectors: usize) -> Vec<u8> {
    let tri = |n: i64, period: i64, amp: i64| -> i64 {
        let mut p = n % period;
        if p > period / 2 {
            p = period - p;
        }
        (p * 4 * amp) / period - amp
    };
    let mut out = vec![0u8; sectors * SECTORS];
    for i in 0..sectors * SECTOR_SAMPLES as usize {
        let n = start + i as i64;
        let noise = i64::from((n as u32).wrapping_mul(2654435761) >> 13) & 7;
        let l = tri(n, 100, 9000) + tri(n, 37, 2000) + noise - 4;
        let r = tri(n, 81, 8000) + tri(n, 29, 1500) + (noise ^ 5) / 2 - 2;
        out[i * 4..i * 4 + 2].copy_from_slice(&(l as i16 as u16).to_le_bytes());
        out[i * 4 + 2..i * 4 + 4].copy_from_slice(&(r as i16 as u16).to_le_bytes());
    }
    out
}

pub(crate) fn chd_write(dir: &Path, name: &str, b: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, b).unwrap();
    p
}

pub(crate) fn chd_has_warning(d: &Disc, code: &str) -> bool {
    d.warnings.iter().any(|w| w.code == code)
}

pub(crate) fn chd_read_all(s: &Stream, n: i64) -> Vec<u8> {
    let mut got = vec![0u8; n as usize];
    let m = s.read_at(&mut got, 0).unwrap();
    assert_eq!(m as i64, n, "read {m} of {n}");
    got
}

pub(crate) fn chd_testdata(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join(name)
}

/// A CHD with no compression, as a test can build without any tool: a header, frames, a map with
/// a number for each hunk, and the track list.
#[derive(Default, Clone)]
pub(crate) struct ChdImage {
    pub(crate) version: u32,
    pub(crate) hunk: u32,
    pub(crate) unit: u32,
    pub(crate) logical: u64,
    pub(crate) meta: Vec<String>,
    pub(crate) meta_tag: &'static str,
    /// Already big-endian with subcode.
    pub(crate) frames: Vec<u8>,
    pub(crate) bad_map: bool,
    pub(crate) compress: [u32; 4],
}

impl ChdImage {
    pub(crate) fn build(&self) -> Vec<u8> {
        let version = if self.version == 0 { 5 } else { self.version };
        let hunk = if self.hunk == 0 {
            CHD_FRAME_BYTES as u32 * 8
        } else {
            self.hunk
        };
        let unit = if self.unit == 0 {
            CHD_FRAME_BYTES as u32
        } else {
            self.unit
        };
        let logical = if self.logical == 0 {
            self.frames.len() as u64
        } else {
            self.logical
        };
        let meta_tag = if self.meta_tag.is_empty() {
            "CHT2"
        } else {
            self.meta_tag
        };
        let hunks = self.frames.len().div_ceil(hunk as usize);
        let mut out = vec![0u8; CHD_HEADER_BYTES];
        out[..8].copy_from_slice(b"MComprHD");
        out[8..12].copy_from_slice(&(CHD_HEADER_BYTES as u32).to_be_bytes());
        out[12..16].copy_from_slice(&version.to_be_bytes());
        for (i, v) in self.compress.iter().enumerate() {
            out[16 + i * 4..20 + i * 4].copy_from_slice(&v.to_be_bytes());
        }
        out[32..40].copy_from_slice(&logical.to_be_bytes());
        out[56..60].copy_from_slice(&hunk.to_be_bytes());
        out[60..64].copy_from_slice(&unit.to_be_bytes());
        // The hunks go on whole multiples of a hunk, as an uncompressed map counts them.
        let at = out.len() as u64; // the metadata comes next
        out[48..56].copy_from_slice(&at.to_be_bytes());
        for (i, m) in self.meta.iter().enumerate() {
            let next = if i + 1 < self.meta.len() {
                out.len() as u64 + 16 + m.len() as u64 + 1
            } else {
                0
            };
            let mut h = [0u8; 16];
            h[..4].copy_from_slice(meta_tag.as_bytes());
            h[4..8].copy_from_slice(&((m.len() as u32 + 1) | 1 << 24).to_be_bytes());
            h[8..16].copy_from_slice(&next.to_be_bytes());
            out.extend_from_slice(&h);
            out.extend_from_slice(m.as_bytes());
            out.push(0);
        }
        let at = out.len() as u64;
        out[40..48].copy_from_slice(&at.to_be_bytes());
        let map_at = out.len();
        out.resize(out.len() + hunks * 4, 0);
        while out.len() % hunk as usize != 0 {
            out.push(0);
        }
        for i in 0..hunks {
            let n = out.len() as u32 / hunk;
            out[map_at + i * 4..map_at + i * 4 + 4].copy_from_slice(&n.to_be_bytes());
            let mut h = vec![0u8; hunk as usize];
            let from = i * hunk as usize;
            let upto = (from + hunk as usize).min(self.frames.len());
            h[..upto - from].copy_from_slice(&self.frames[from..upto]);
            out.extend_from_slice(&h);
        }
        if self.bad_map {
            out[map_at..map_at + 4].copy_from_slice(&0xffff_fff0u32.to_be_bytes());
        }
        out
    }
}

/// Turns little-endian audio into CHD's frames, padded to a multiple of 4.
pub(crate) fn frames_of(pcm: &[u8]) -> Vec<u8> {
    let mut n = pcm.len() / SECTORS;
    let mut out = Vec::with_capacity((n + 4) * CHD_FRAME_BYTES);
    for i in 0..n {
        let mut s = pcm[i * SECTORS..(i + 1) * SECTORS].to_vec();
        swap16(&mut s, 0);
        out.extend_from_slice(&s);
        out.extend_from_slice(&[0u8; CHD_SUB_BYTES]);
    }
    while n % CHD_TRACK_PAD != 0 {
        out.extend_from_slice(&[0u8; CHD_FRAME_BYTES]);
        n += 1;
    }
    out
}

pub(crate) fn track_line(
    n: i64,
    kind: &str,
    frames: i64,
    pregap: i64,
    pgtype: &str,
    postgap: i64,
) -> String {
    format!(
        "TRACK:{n} TYPE:{kind} SUBTYPE:NONE FRAMES:{frames} PREGAP:{pregap} PGTYPE:{pgtype} PGSUB:NONE POSTGAP:{postgap}"
    )
}

pub(crate) fn chd_open_stream(path: &Path) -> (Arc<Disc>, Stream) {
    let d = Arc::new(Disc::open(Arc::new(StdFs), path).unwrap());
    let s = Stream::new(d.clone(), None, 1, false).unwrap();
    (d, s)
}

fn both(a: &[u8], b: &[u8]) -> Vec<u8> {
    [a, b].concat()
}

#[test]
fn chd_hand_built() {
    let one = chd_tone(0, 103);
    let two = chd_tone(103 * SECTOR_SAMPLES, 200);
    let img = ChdImage {
        frames: both(&frames_of(&one), &frames_of(&two)),
        meta: vec![
            track_line(1, "AUDIO", 103, 0, "NONE", 0),
            track_line(2, "AUDIO", 200, 50, "VAUDIO", 0),
            track_line(3, "AUDIO", 0, 0, "NONE", 0),
        ],
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let (d, s) = chd_open_stream(&chd_write(dir.path(), "Hand Built.chd", &img.build()));
    assert!(
        d.format == "chd" && d.text.title == "Hand Built",
        "disc = {d:?}"
    );
    let want = [(0, 0, 103), (103, 153, 303)];
    assert_eq!(d.tracks.len(), want.len(), "tracks = {:?}", d.tracks);
    for (i, w) in want.iter().enumerate() {
        let tr = &d.tracks[i];
        assert!(
            tr.pregap == w.0 && tr.start == w.1 && tr.end == w.2 && tr.audio,
            "track {} = {tr:?}, want {w:?}",
            i + 1
        );
    }
    assert!(
        chd_read_all(&s, s.size()) == both(&one, &two),
        "the stream differs from what went in, past the padding"
    );
    assert!(
        !chd_has_warning(&d, "byte-order"),
        "CHD's byte order is a fact of the format and shouldn't be questioned"
    );
}

/// A pregap that isn't stored is silence, and takes up no room in the file.
#[test]
fn chd_pregap_not_stored() {
    let data = [1u8, 2, 3, 4].repeat(16 * SECTORS / 4);
    let audio = chd_tone(0, 100);
    let img = ChdImage {
        frames: both(&frames_of(&data), &frames_of(&audio)),
        meta: vec![
            track_line(1, "MODE1_RAW", 16, 0, "NONE", 0),
            track_line(2, "AUDIO", 100, 150, "AUDIO", 30),
        ],
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let (d, s) = chd_open_stream(&chd_write(dir.path(), "x.chd", &img.build()));
    assert!(
        !d.tracks[0].audio && d.tracks[0].mode == "MODE1/2352" && chd_has_warning(&d, "data-track"),
        "track 1 = {:?}",
        d.tracks[0]
    );
    let tr = &d.tracks[1];
    assert!(
        tr.pregap == 16 && tr.start == 166 && tr.end == 296,
        "track 2 = {tr:?}"
    );
    let mut want = vec![0u8; 280 * SECTORS];
    want[150 * SECTORS..150 * SECTORS + audio.len()].copy_from_slice(&audio);
    assert!(
        chd_read_all(&s, s.size()) == want,
        "the stream should be silence, the audio, and silence"
    );
}

#[test]
fn chd_refusals() {
    let audio = frames_of(&chd_tone(0, 16));
    let good = track_line(1, "AUDIO", 16, 0, "NONE", 0);
    let frame = CHD_FRAME_BYTES as u32;
    let cases: Vec<(&str, ChdImage, ErrorKind)> = vec![
        (
            "an old version",
            ChdImage {
                version: 4,
                frames: audio.clone(),
                meta: vec![good.clone()],
                ..Default::default()
            },
            ErrorKind::Unsupported,
        ),
        (
            "a hard disk",
            ChdImage {
                frames: audio.clone(),
                meta: vec!["CYLS:1,HEADS:1,SECS:1,BPS:512".into()],
                meta_tag: "GDDD",
                ..Default::default()
            },
            ErrorKind::NotCd,
        ),
        (
            "a GD-ROM",
            ChdImage {
                frames: audio.clone(),
                meta: vec!["TRACK:1 TYPE:MODE1 SUBTYPE:NONE FRAMES:1 PAD:0".into()],
                meta_tag: "CHGT",
                ..Default::default()
            },
            ErrorKind::Unsupported,
        ),
        (
            "only data",
            ChdImage {
                frames: audio.clone(),
                meta: vec![track_line(1, "MODE1_RAW", 16, 0, "NONE", 0)],
                ..Default::default()
            },
            ErrorKind::NoAudio,
        ),
        (
            "too large for any CD",
            ChdImage {
                logical: 2 << 30,
                frames: audio.clone(),
                meta: vec![good.clone()],
                ..Default::default()
            },
            ErrorKind::NotCd,
        ),
        (
            "a giant hunk",
            ChdImage {
                hunk: frame * 4096,
                frames: audio.clone(),
                meta: vec![good.clone()],
                ..Default::default()
            },
            ErrorKind::NotCd,
        ),
        (
            "the wrong frame size",
            ChdImage {
                hunk: 4096,
                unit: 512,
                frames: audio.clone(),
                meta: vec![good.clone()],
                ..Default::default()
            },
            ErrorKind::NotCd,
        ),
    ];
    for (name, img, want) in cases {
        let dir = tempfile::tempdir().unwrap();
        let p = chd_write(dir.path(), "x.chd", &img.build());
        match Disc::open_audio(Arc::new(StdFs), &p) {
            Err(e) if e.kind() == want => {}
            other => panic!("{name}: err = {:?}, want {want:?}", other.err()),
        }
    }
    for junk in [Vec::new(), b"MComprHD".to_vec(), b"x".repeat(200)] {
        let dir = tempfile::tempdir().unwrap();
        let r = Disc::open(Arc::new(StdFs), &chd_write(dir.path(), "x.chd", &junk));
        assert!(
            matches!(&r, Err(e) if e.kind() == ErrorKind::NotCd),
            "junk: err = {:?}",
            r.err()
        );
    }
}

/// An image that is only the changes from another one can't be played by itself.
#[test]
fn chd_with_parent_is_refused() {
    let img = ChdImage {
        frames: frames_of(&chd_tone(0, 16)),
        meta: vec![track_line(1, "AUDIO", 16, 0, "NONE", 0)],
        ..Default::default()
    };
    let mut b = img.build();
    // A hunk never written comes from the parent in an image that has one.
    let map_at = u64::from_be_bytes(b[40..48].try_into().unwrap()) as usize;
    b[map_at..map_at + 4].copy_from_slice(&0u32.to_be_bytes());
    let dir = tempfile::tempdir().unwrap();
    if let Err(e) = Disc::open(Arc::new(StdFs), &chd_write(dir.path(), "plain.chd", &b)) {
        panic!("with no parent that hunk is just zeroes: {e}");
    }
    b[104] = 1;
    let r = Disc::open(Arc::new(StdFs), &chd_write(dir.path(), "child.chd", &b));
    assert!(
        matches!(&r, Err(e) if e.kind() == ErrorKind::Unsupported),
        "err = {:?}",
        r.err()
    );
}

/// The map claims a place well past the end of the file: that hunk is silence.
#[test]
fn chd_hunk_past_the_end() {
    let audio = chd_tone(0, 160);
    let img = ChdImage {
        frames: frames_of(&audio),
        bad_map: true,
        meta: vec![track_line(1, "AUDIO", 160, 0, "NONE", 0)],
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let (d, s) = chd_open_stream(&chd_write(dir.path(), "x.chd", &img.build()));
    assert!(
        chd_has_warning(&d, "truncated"),
        "warnings = {:?}",
        d.warnings
    );
    let mut want = audio.clone();
    want[..8 * SECTORS].fill(0);
    assert!(
        chd_read_all(&s, s.size()) == want,
        "only the hunk that isn't there should be silent"
    );
}

#[test]
fn chd_crc() {
    // The standard check value for this CRC-16.
    let got = crc_chd(0xffff, b"123456789");
    assert_eq!(got, 0x29b1, "crc = {got:04x}");
}

/// Images chdman really made, from the same integer tones, kept small. How they were made is in
/// `chdman_fixtures`.
#[test]
fn chd_from_chdman() {
    let want = chd_tone(0, 24);
    for name in ["tones_cdlz.chd", "tones_cdzl.chd", "tones_cdfl.chd"] {
        let (d, s) = chd_open_stream(&chd_testdata(name));
        assert!(
            d.tracks.len() == 2
                && d.tracks[1].pregap == 10
                && d.tracks[1].start == 14
                && d.tracks[1].end == 24,
            "{name}: tracks = {:?}",
            d.tracks
        );
        assert!(
            chd_read_all(&s, s.size()) == want,
            "{name}: the stream differs from the tone that went in"
        );
    }
    let path = chd_testdata("mixed.chd");
    let (d, s) = chd_open_stream(&path);
    assert!(
        d.tracks.len() == 2 && !d.tracks[0].audio && d.tracks[1].audio,
        "tracks = {:?}",
        d.tracks
    );
    assert!(
        chd_read_all(&s, s.size()) == chd_tone(0, 12),
        "the audio after a data track differs"
    );
    // It is only worth having if the bitmap really is in use.
    let src: Src = Arc::new(std::fs::File::open(&path).unwrap());
    let size = std::fs::metadata(&path).unwrap().len() as i64;
    let mut c = open_chd(src, size).unwrap();
    c.read_tracks().unwrap();
    c.read_map().unwrap();
    let mut head = [0u8; 1];
    assert!(
        c.read_bytes_for_test(&mut head, c.entries[0].offset) && head[0] != 0,
        "the first hunk's bitmap is {head:x?}"
    );
}

/// A CHD with the track list of a cue sheet must play exactly as the cue sheet does.
pub(crate) fn compare_discs(chd: &Path, cue: &Path) {
    let (dc, sc) = chd_open_stream(chd);
    let (dq, sq) = chd_open_stream(cue);
    assert_eq!(
        dc.tracks.len(),
        dq.tracks.len(),
        "{} tracks, the cue sheet has {}",
        dc.tracks.len(),
        dq.tracks.len()
    );
    for i in 0..dc.tracks.len() {
        let (a, b) = (&dc.tracks[i], &dq.tracks[i]);
        assert!(
            a.number == b.number
                && a.audio == b.audio
                && a.pregap == b.pregap
                && a.start == b.start
                && a.end == b.end,
            "track {}: {a:?}\nthe cue sheet says: {b:?}",
            i + 1
        );
    }
    assert_eq!(
        sc.size(),
        sq.size(),
        "stream is {} bytes, the cue sheet's is {}",
        sc.size(),
        sq.size()
    );
    let (x, y) = (chd_read_all(&sc, sc.size()), chd_read_all(&sq, sq.size()));
    if let Some(i) = x.iter().zip(&y).position(|(a, b)| a != b) {
        panic!(
            "the streams first differ at byte {i}, sample {}",
            i / SAMPLE_BYTES as usize
        );
    }
}

/// A cue sheet and the bin it needs.
pub(crate) struct ChdmanDisc {
    name: &'static str,
    cue: &'static str,
    bin: Vec<u8>,
    more: Vec<(&'static str, Vec<u8>)>,
}

pub(crate) fn chdman_discs() -> Vec<ChdmanDisc> {
    let data_sector = |n: usize| -> Vec<u8> {
        let mut out = vec![0u8; n * SECTORS];
        for i in 0..n {
            let s = &mut out[i * SECTORS..(i + 1) * SECTORS];
            s[1..11].fill(0xff);
            s[15] = 1;
            for (j, b) in s.iter_mut().enumerate().skip(16) {
                *b = ((i + j) * 3) as u8;
            }
        }
        out
    };
    vec![
        ChdmanDisc {
            name: "plain",
            cue: "FILE \"x.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 00 00:02:10\nINDEX 01 00:03:11\nTRACK 03 AUDIO\nINDEX 01 00:05:37\n",
            bin: chd_tone(0, 700),
            more: vec![],
        },
        ChdmanDisc {
            name: "pregaps",
            cue: "FILE \"x.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 00 00:00:00\nINDEX 01 00:02:00\nTRACK 02 AUDIO\nPREGAP 00:01:00\nINDEX 01 00:04:00\nTRACK 03 AUDIO\nINDEX 01 00:05:13\nPOSTGAP 00:01:00\nTRACK 04 AUDIO\nINDEX 00 00:06:00\nINDEX 01 00:06:40\n",
            bin: chd_tone(0, 600),
            more: vec![],
        },
        ChdmanDisc {
            name: "data first",
            cue: "FILE \"x.bin\" BINARY\nTRACK 01 MODE1/2352\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 00 00:02:00\nINDEX 01 00:04:00\nTRACK 03 AUDIO\nINDEX 01 00:05:50\n",
            bin: both(&data_sector(150), &chd_tone(0, 450)),
            more: vec![],
        },
        ChdmanDisc {
            name: "data last",
            cue: "FILE \"x.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nTRACK 02 MODE1/2352\nINDEX 00 00:04:00\nINDEX 01 00:04:10\n",
            bin: both(&chd_tone(0, 300), &data_sector(101)),
            more: vec![],
        },
        ChdmanDisc {
            name: "a file for each track",
            cue: "FILE \"x.bin\" BINARY\nTRACK 01 MODE1/2352\nINDEX 01 00:00:00\nFILE \"2.bin\" BINARY\nTRACK 02 AUDIO\nINDEX 00 00:00:00\nINDEX 01 00:02:00\nFILE \"3.bin\" BINARY\nTRACK 03 AUDIO\nINDEX 00 00:00:00\nINDEX 01 00:00:37\n",
            bin: data_sector(77),
            more: vec![
                ("2.bin", chd_tone(0, 321)),
                ("3.bin", chd_tone(321 * SECTOR_SAMPLES, 111)),
            ],
        },
    ]
}

/// Where chdman is, if `WITTYCD_CHDMAN` names it.
fn chdman() -> Option<String> {
    std::env::var("WITTYCD_CHDMAN")
        .ok()
        .filter(|s| !s.is_empty())
}

fn run_chdman(chdman: &str, args: &[&str]) -> Result<(), String> {
    let out = Command::new(chdman)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// Runs against the real tool when `WITTYCD_CHDMAN` names it: every disc through every form of
/// compression chdman offers for a CD.
#[test]
fn chdman_made_images() {
    let Some(chdman) = chdman() else { return };
    let two = (CHD_FRAME_BYTES * 2).to_string();
    let forty = (CHD_FRAME_BYTES * 40).to_string();
    let options: Vec<Vec<&str>> = vec![
        vec![], // chdman's own choice
        vec!["-c", "cdlz"],
        vec!["-c", "cdzl"],
        vec!["-c", "cdfl"],
        vec!["-c", "none"],
        vec!["-c", "zlib"],
        vec!["-c", "lzma"],
        vec!["-c", "flac"],
        vec!["-c", "huff"],
        vec!["-hs", &two],
        vec!["-hs", &forty, "-c", "cdlz,cdfl"],
        vec!["-hs", &forty, "-c", "cdzl"],
    ];
    for disc in chdman_discs() {
        let dir = tempfile::tempdir().unwrap();
        chd_write(dir.path(), "x.bin", &disc.bin);
        for (name, b) in &disc.more {
            chd_write(dir.path(), name, b);
        }
        let cue = chd_write(dir.path(), "x.cue", disc.cue.as_bytes());
        for opt in &options {
            let out = dir.path().join("x.chd");
            let (cue_s, out_s) = (
                cue.to_string_lossy().into_owned(),
                out.to_string_lossy().into_owned(),
            );
            let mut args = vec!["createcd", "-f", "-i", &cue_s, "-o", &out_s];
            args.extend(opt);
            if let Err(e) = run_chdman(&chdman, &args) {
                panic!("{} {opt:?}: chdman: {e}", disc.name);
            }
            compare_discs(&out, &cue);
        }
    }
}

/// A form of compression this module doesn't read is refused in so many words.
#[test]
fn chdman_zstd_is_refused() {
    let Some(chdman) = chdman() else { return };
    let dir = tempfile::tempdir().unwrap();
    chd_write(dir.path(), "x.bin", &chd_tone(0, 100));
    let cue = chd_write(
        dir.path(),
        "x.cue",
        b"FILE \"x.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    let out = dir.path().join("x.chd");
    let (cue_s, out_s) = (
        cue.to_string_lossy().into_owned(),
        out.to_string_lossy().into_owned(),
    );
    if run_chdman(
        &chdman,
        &["createcd", "-f", "-i", &cue_s, "-o", &out_s, "-c", "cdzs"],
    )
    .is_err()
    {
        return; // this chdman can't make one
    }
    let r = Disc::open(Arc::new(StdFs), &out);
    assert!(
        matches!(&r, Err(e) if e.kind() == ErrorKind::Unsupported && e.to_string().contains("cdzs")),
        "err = {:?}",
        r.err()
    );
}

/// A karaoke disc's graphics travel in the subcode, which chdman keeps from a .toc.
#[test]
fn chdman_graphics() {
    let Some(chdman) = chdman() else { return };
    const GRAPHICS_PACKET: usize = 24;
    const GRAPHICS_COMMAND: u8 = 0x09;
    let dir = tempfile::tempdir().unwrap();
    const SECTORS_N: usize = 100;
    let pcm = chd_tone(0, SECTORS_N);
    let mut bin = Vec::new();
    let mut want = Vec::with_capacity(SECTORS_N * CHD_SUB_BYTES);
    for i in 0..SECTORS_N {
        bin.extend_from_slice(&pcm[i * SECTORS..(i + 1) * SECTORS]);
        let mut sub = vec![0u8; CHD_SUB_BYTES];
        for j in 0..4 {
            sub[j * GRAPHICS_PACKET] = GRAPHICS_COMMAND;
            sub[j * GRAPHICS_PACKET + 1] = (i + j) as u8 & 0x3f;
        }
        bin.extend_from_slice(&sub);
        want.extend_from_slice(&sub);
    }
    chd_write(dir.path(), "k.bin", &bin);
    let toc = chd_write(
        dir.path(),
        "k.toc",
        b"CD_DA\nTRACK AUDIO RW_RAW\nDATAFILE \"k.bin\" 00:01:25\n",
    );
    let out = dir.path().join("k.chd");
    let (toc_s, out_s) = (
        toc.to_string_lossy().into_owned(),
        out.to_string_lossy().into_owned(),
    );
    if let Err(e) = run_chdman(&chdman, &["createcd", "-f", "-i", &toc_s, "-o", &out_s]) {
        panic!("chdman: {e}");
    }
    let (d, s) = chd_open_stream(&out);
    assert!(d.has_graphics, "no graphics found: {d:?}");
    let got = d.read_graphics(0, SECTORS_N as i64).unwrap();
    assert!(got == want, "the graphics differ");
    assert_eq!(
        s.samples(),
        SECTORS_N as i64 * SECTOR_SAMPLES,
        "{} samples",
        s.samples()
    );
}

/// Remakes what is in testdata: run with `WITTYCD_CHDMAN` and `WITTYCD_MAKE_FIXTURES` set, and
/// ffmpeg on the path. Only generated tones go in.
#[test]
fn chdman_fixtures() {
    let Some(chdman) = chdman() else { return };
    if std::env::var("WITTYCD_MAKE_FIXTURES").map_or(true, |v| v.is_empty()) {
        return; // this only remakes the kept test images
    }
    let dir = tempfile::tempdir().unwrap();
    chd_write(dir.path(), "x.bin", &chd_tone(0, 24));
    let cue = chd_write(
        dir.path(),
        "x.cue",
        b"FILE \"x.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 00 00:00:10\nINDEX 01 00:00:14\n",
    );
    let s = |p: &Path| p.to_string_lossy().into_owned();
    for codec in ["cdlz", "cdzl", "cdfl"] {
        let out = s(&chd_testdata(&format!("tones_{codec}.chd")));
        run_chdman(
            &chdman,
            &["createcd", "-f", "-i", &s(&cue), "-o", &out, "-c", codec],
        )
        .unwrap();
    }
    // Sync and nothing else is a sector whose error correction checks out, so chdman marks it in
    // the hunk's bitmap. With only two of them, audio shares that hunk.
    let mut data = vec![0u8; 2 * SECTORS];
    for i in 0..2 {
        data[i * SECTORS + 1..i * SECTORS + 11].fill(0xff);
    }
    chd_write(dir.path(), "m.bin", &both(&data, &chd_tone(0, 12)));
    let mixed = chd_write(
        dir.path(),
        "m.cue",
        b"FILE \"m.bin\" BINARY\nTRACK 01 MODE1/2352\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 01 00:00:02\n",
    );
    run_chdman(
        &chdman,
        &[
            "createcd",
            "-f",
            "-i",
            &s(&mixed),
            "-o",
            &s(&chd_testdata("mixed.chd")),
            "-c",
            "cdlz",
        ],
    )
    .unwrap();
    let raw = chd_write(dir.path(), "lpc.raw", &chd_tone(0, 40));
    let flac = s(&chd_testdata("lpc.flac"));
    let out = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "s16le",
            "-ar",
            "44100",
            "-ac",
            "2",
            "-i",
            &s(&raw),
            "-compression_level",
            "12",
            &flac,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ffmpeg: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn huffman_refuses_nonsense() {
    assert!(
        Huffman::new(&[1, 1, 1], 8).is_none(),
        "three codes of one bit can't exist"
    );
    assert!(
        Huffman::new(&[9], 8).is_none(),
        "a code longer than the limit"
    );
    // A code the table doesn't have is an error, not a loop.
    if let Some(h) = Huffman::new(&[2, 2], 8) {
        assert!(
            h.decode(&mut FlacBits::new(&[0xff])).is_none(),
            "a code that doesn't exist was decoded"
        );
    }
}

/// A real raw LZMA stream from liblzma: lc=3, lp=0, pb=2, with matches at new distances, repeats
/// and literals after matches.
pub(crate) const LZMA_VECTOR: &str = "003a1a08ce76c7e5e9d60734c3d10ebfce55e1aabde0d53fc90ddc5631300e113949adc0bc3f1c663c2c9e4ccd9a38a918ac069cd70d96b592a749c3672b627ee9b3defd309e2523fca21ac801a0070930043d3eba7c033bfcc7fb045f503c411612098406203ef9c45db87f271a0e5fbe92cc02e9de38e52a0e698088b2ba6c074f360504ea6d13fe012a2c5ca15be0d33e758988548a952d3ccd0796a149e3d0e84fd25860a683e23b7c1016d0b897f9a702806744c1503430c2daed5b81474f8a0911219b643450b4f41bc848dd13663d0cf4bac5a559562027f100403971f47828dd3e3b0015422329b588daf51ac54dd2138d4e52a39abc5f6fa165d59ba2f76619566a6f6cadb22d7a6cecda834e12c5c7d6a5d4da947e5d540aecefa32ff964e420974a25983fb16d25203cf8a3c6e99cdbefb385286fb571e44cbd967e1cfa900eb065bbd144f1923ff84fbf67b864070cba6ed5a153c44116b03507d5094c3a9936df12db83e1de36931159426a0af0052bfa304b4b12932cd0ff6be135e4685a70cd026809698205fb82303a4b0cd15ee5fcde4531fbc16447f7ba4c2fb104301be6fa1adadced4d9768af6186d08181d60339951f849bb79ef4ccea1bac92c365360d083a07dd251fb5a6b286a501554e44fc5798abc76262bc4008af326d32a6b3eae532d52e218444d80cdcda599cba5600b9db593221517304aa4bfffc582501";

pub(crate) fn hex_decode(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

#[test]
fn lzma_vector() {
    let src = hex_decode(LZMA_VECTOR);
    let want = lzma_plain();
    let mut got = vec![0u8; want.len()];
    let mut z = LzmaDecoder::default();
    z.decode(&mut got, &src, 3, 0, 2).unwrap();
    assert!(got == want, "the output differs");
    // Used again it starts fresh.
    assert!(
        z.decode(&mut got, &src, 3, 0, 2).is_ok() && got == want,
        "a second use differs"
    );
    // Cut short or damaged: an error or wrong bytes, and nothing worse.
    for i in 0..src.len() {
        let r = z.decode(&mut got, &src[..i], 3, 0, 2);
        assert!(
            !(r.is_ok() && i + 16 < src.len()),
            "cut to {i} of {} bytes and no error",
            src.len()
        );
    }
    for i in 0..src.len() {
        let mut bad = src.clone();
        bad[i] ^= 0x55;
        let _ = z.decode(&mut got, &bad, 3, 0, 2);
    }
    for s in [[9, 0, 2], [3, 5, 2], [3, 0, 5]] {
        assert!(
            z.decode(&mut got, &src, s[0], s[1], s[2]).is_err(),
            "settings {s:?} should be refused"
        );
    }
}

/// What the vector decodes to.
pub(crate) fn lzma_plain() -> Vec<u8> {
    let mut b = Vec::new();
    for i in 0..400u64 {
        match i % 7 {
            0 | 1 => b.extend_from_slice(format!("the quick brown fox {} ", i % 13).as_bytes()),
            2 => b.extend_from_slice(&"ab".repeat(1 + (i % 40) as usize).into_bytes()),
            3 => b.push((i.wrapping_mul(2654435761) >> 11) as u8),
            _ => b.extend_from_slice(format!("jumps over the lazy dog {}\n", i % 5).as_bytes()),
        }
    }
    b
}
