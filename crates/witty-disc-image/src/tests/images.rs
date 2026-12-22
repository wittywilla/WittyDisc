// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Data tracks in every image form: their 2048-byte user data read back whatever mode the sectors
//! are stored in (cooked 2048, raw Mode 1 and Mode 2 at 2352, Mode 2 at 2336, and with subchannel
//! after each), bare images with no sheet, MDS and MDF for a CD and a DVD, a disc far
//! longer than a CD, and a file system read from inside an image by witty-isofs.

use crate::{
    Disc, ErrorKind, MAX_SECTORS, USER_DATA_BYTES, UserData,
    fs::{Entry, Fs, Meta, ReadAt, Src, StdFs},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

const U: usize = USER_DATA_BYTES;

fn write(dir: &Path, name: &str, b: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, b).unwrap();
    p
}

/// A CloneCD table of contents entry (the audio side's tests have their own).
fn ccd_entry_text(n: i64, session: i64, point: i64, control: i64, plba: i64) -> String {
    format!(
        "[Entry {n}]\nSession={session}\nPoint=0x{point:02x}\nADR=0x01\nControl=0x{control:02x}\nTrackNo=0\nAMin=0\nASec=0\nAFrame=0\nALBA=-150\nZero=0\nPMin={}\nPSec={}\nPFrame={}\nPLBA={plba}\n",
        (plba + 150) / 4500,
        (plba + 150) / 75 % 60,
        (plba + 150) % 75
    )
}

/// `n` sectors of user data, each different and not all one value.
pub(super) fn payload(n: usize) -> Vec<u8> {
    (0..n * U)
        .map(|i| ((i / U) as u8).wrapping_mul(31) ^ (i as u8).wrapping_mul(7) ^ 0x5a)
        .collect()
}

/// How a test stores each 2048 bytes of user data.
#[derive(Clone, Copy)]
pub(super) enum Form {
    Cooked,
    Mode1,
    Mode2,
    Mode2_2336,
}

/// Stores user data as sectors of a form, with 96 bytes of subchannel after each when `sub`.
pub(super) fn sectors(data: &[u8], form: Form, sub: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, s) in data.chunks_exact(U).enumerate() {
        let sync = [
            0u8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0,
        ];
        let header = |mode: u8| [(i / 4500) as u8, (i / 75 % 60) as u8, (i % 75) as u8, mode];
        match form {
            Form::Cooked => out.extend_from_slice(s),
            Form::Mode1 => {
                out.extend_from_slice(&sync);
                out.extend_from_slice(&header(1));
                out.extend_from_slice(s);
                out.extend_from_slice(&[0u8; 288]);
            }
            Form::Mode2 => {
                out.extend_from_slice(&sync);
                out.extend_from_slice(&header(2));
                out.extend_from_slice(&[0, 0, 8, 0, 0, 0, 8, 0]);
                out.extend_from_slice(s);
                out.extend_from_slice(&[0u8; 280]);
            }
            Form::Mode2_2336 => {
                out.extend_from_slice(&[0, 0, 8, 0, 0, 0, 8, 0]);
                out.extend_from_slice(s);
                out.extend_from_slice(&[0u8; 280]);
            }
        }
        if sub {
            out.extend_from_slice(&[0x40u8; 96]);
        }
    }
    out
}

fn open_any(path: &Path) -> Disc {
    Disc::open(Arc::new(StdFs), path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The user data of sectors `from..from + n`.
fn user(d: &Disc, from: i64, n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n * U];
    d.read_user_data(from, &mut b).unwrap();
    b
}

/// Opens `sheet` (a cue or TOC file naming `bin`) over `data` stored in a form, and checks the
/// user data reads back whole and from the middle, and that the disc is refused for music.
fn check_mode(sheet_name: &str, sheet: &str, label: &str, form: Form, sub: bool) {
    let dir = tempfile::tempdir().unwrap();
    let data = payload(20);
    write(dir.path(), "d.bin", &sectors(&data, form, sub));
    let p = write(dir.path(), sheet_name, sheet.as_bytes());
    let d = open_any(&p);
    assert_eq!(d.tracks.len(), 1, "{label}");
    assert_eq!(d.tracks[0].mode, label);
    assert!(
        !d.tracks[0].audio && d.tracks[0].end == 20,
        "{label}: {:?}",
        d.tracks[0]
    );
    assert!(user(&d, 0, 20) == data, "{label}: the user data differs");
    assert!(
        user(&d, 7, 3) == data[7 * U..10 * U],
        "{label}: sectors from the middle differ"
    );
    // Only plain 2048-byte sectors lie in the file as one run a transcoder can read.
    let place = Arc::new(open_any(&p)).user_data(1).unwrap().place();
    let bin = dir.path().join("d.bin");
    let whole = (label == "MODE1/2048").then_some((bin, 0));
    assert_eq!(place, whole, "{label}: where the user data lies");
    let e = Disc::open_audio(Arc::new(StdFs), &p).unwrap_err();
    assert!(
        e.kind() == ErrorKind::NoAudio,
        "{label}: a data disc opened for music: {e}"
    );
}

pub(super) fn cue(mode: &str) -> String {
    format!("FILE \"d.bin\" BINARY\nTRACK 01 {mode}\nINDEX 01 00:00:00\n")
}

#[test]
fn user_data_of_cooked_2048_byte_sectors() {
    check_mode(
        "d.cue",
        &cue("MODE1/2048"),
        "MODE1/2048",
        Form::Cooked,
        false,
    );
}

#[test]
fn user_data_of_mode2_form1_at_2336() {
    check_mode(
        "d.cue",
        &cue("MODE2/2336"),
        "MODE2/2336",
        Form::Mode2_2336,
        false,
    );
}

#[test]
fn user_data_of_raw_mode1_at_2352() {
    check_mode(
        "d.cue",
        &cue("MODE1/2352"),
        "MODE1/2352",
        Form::Mode1,
        false,
    );
}

#[test]
fn user_data_of_raw_mode2_form1_at_2352() {
    check_mode(
        "d.cue",
        &cue("MODE2/2352"),
        "MODE2/2352",
        Form::Mode2,
        false,
    );
}

#[test]
fn user_data_of_raw_sectors_with_subchannel_at_2448() {
    let toc = |mode: &str| format!("CD_ROM\nTRACK {mode} RW_RAW\nDATAFILE \"d.bin\"\n");
    check_mode("d.toc", &toc("MODE1_RAW"), "MODE1/2352", Form::Mode1, true);
    check_mode("d.toc", &toc("MODE2_RAW"), "MODE2/2352", Form::Mode2, true);
}

/// A Mode 2 track can mix Form 1 sectors with Form 2 ones (video or sound, 2324 bytes, no 2048-byte
/// user data). A Form 2 sector is a plain error, whatever size the sectors are stored at, and the
/// Form 1 sectors around it still read.
#[test]
fn a_form2_sector_in_a_form1_track_is_an_error() {
    let toc = |mode: &str| format!("CD_ROM\nTRACK {mode}\nDATAFILE \"d.bin\"\n");
    for (sheet_name, sheet, form, sub, stride, submode_at) in [
        ("d.cue", cue("MODE2/2352"), Form::Mode2, false, 2352, 18),
        (
            "d.toc",
            toc("MODE2_RAW RW_RAW"),
            Form::Mode2,
            true,
            2448,
            18,
        ),
        ("d.cue", cue("MODE2/2336"), Form::Mode2_2336, false, 2336, 2),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let data = payload(10);
        let mut bin = sectors(&data, form, sub);
        bin[5 * stride + submode_at] |= 0x20; // sector 5 is Form 2
        write(dir.path(), "d.bin", &bin);
        let d = open_any(&write(dir.path(), sheet_name, sheet.as_bytes()));
        let mut b = vec![0u8; U];
        let e = d.read_user_data(5, &mut b).unwrap_err();
        assert!(
            e.to_string().contains("sector 5 is Mode 2 Form 2"),
            "{sheet}: {e}"
        );
        let e = d.read_user_data(3, &mut vec![0u8; 4 * U]).unwrap_err();
        assert!(
            e.to_string().contains("Form 2"),
            "{sheet}: a read running into it: {e}"
        );
        assert!(
            user(&d, 0, 5) == data[..5 * U],
            "{sheet}: the sectors before it differ"
        );
        assert!(
            user(&d, 6, 4) == data[6 * U..],
            "{sheet}: the sectors after it differ"
        );
    }
}

/// An audio track's sector, or one in no track, is a plain error, never audio read as data.
#[test]
fn an_audio_sector_has_no_user_data() {
    let dir = tempfile::tempdir().unwrap();
    let data = payload(10);
    let mut bin = sectors(&data, Form::Mode1, false);
    bin.extend_from_slice(&vec![0x11u8; 80 * 2352]);
    write(dir.path(), "m.bin", &bin);
    let sheet = b"FILE \"m.bin\" BINARY\nTRACK 01 MODE1/2352\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 01 00:00:10\n";
    let d = open_any(&write(dir.path(), "m.cue", sheet));
    assert!(user(&d, 0, 10) == data, "the data track differs");
    let mut b = vec![0u8; U];
    let e = d.read_user_data(12, &mut b).unwrap_err();
    assert!(e.to_string().contains("isn't in a data track"), "{e}");
    let e = d.read_user_data(9, &mut vec![0u8; 2 * U]).unwrap_err();
    assert!(
        e.to_string().contains("isn't in a data track"),
        "a read running into audio: {e}"
    );
    assert!(d.read_user_data(90_000, &mut b).is_err(), "past the end");
    assert!(
        d.read_user_data(0, &mut b[..100]).is_err(),
        "user data comes in whole sectors"
    );
    let d = Arc::new(d);
    assert!(d.user_data(2).is_none(), "an audio track has no user data");
}

#[cfg(feature = "audio")]
#[test]
fn a_mixed_disc_plays_its_audio_and_reads_its_data() {
    use super::util::tone;
    use crate::Stream;
    let dir = tempfile::tempdir().unwrap();
    let data = payload(10);
    let pcm = tone(0, 80, 440.0);
    let mut bin = sectors(&data, Form::Mode1, false);
    bin.extend_from_slice(&pcm);
    write(dir.path(), "m.bin", &bin);
    let sheet = b"FILE \"m.bin\" BINARY\nTRACK 01 MODE1/2352\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 01 00:00:10\n";
    let cue = write(dir.path(), "m.cue", sheet);
    let d = Arc::new(Disc::open_audio(Arc::new(StdFs), &cue).unwrap());
    assert!(user(&d, 0, 10) == data, "the data track differs");
    let s = Stream::new(d.clone(), None, 1, false).unwrap();
    let mut got = vec![0u8; s.size() as usize];
    s.read_at(&mut got, 0).unwrap();
    assert!(got == pcm, "the audio track differs");
    let mut b = vec![0u8; U];
    assert!(
        d.read_user_data(12, &mut b).is_err(),
        "an audio sector has no user data"
    );
    assert!(
        d.read_user_data(0, &mut b[..100]).is_err(),
        "user data comes in whole sectors"
    );
}

#[test]
fn bare_images_with_no_sheet_are_one_data_track() {
    let dir = tempfile::tempdir().unwrap();
    let data = payload(40);
    for (name, form, sub, mode) in [
        ("a.iso", Form::Cooked, false, "MODE1/2048"),
        ("b.bin", Form::Mode1, false, "MODE1/2352"),
        ("c.img", Form::Mode2, false, "MODE2/2352"),
        ("d.img", Form::Mode1, true, "MODE1/2448"),
        ("e.mdf", Form::Cooked, false, "MODE1/2048"),
    ] {
        let mut b = data.clone();
        if matches!(form, Form::Cooked) {
            // a cooked image is known by its file system's mark
            b[16 * U..16 * U + 6].copy_from_slice(b"\x01CD001");
        }
        let d = open_any(&write(dir.path(), name, &sectors(&b, form, sub)));
        assert_eq!(d.tracks.len(), 1, "{name}");
        assert_eq!(d.tracks[0].mode, mode, "{name}");
        assert!(user(&d, 0, 40) == b, "{name}: the user data differs");
    }
    // Sound with no sheet is still one long audio track.
    let pcm: Vec<u8> = (0..300 * 588)
        .flat_map(|i| {
            (((i as f64 * 0.0627).sin() * 9000.0) as i16)
                .to_le_bytes()
                .repeat(2)
        })
        .collect();
    let d = Disc::open_audio(Arc::new(StdFs), &write(dir.path(), "music.bin", &pcm)).unwrap();
    assert!(d.tracks.len() == 1 && d.tracks[0].audio, "{:?}", d.tracks);
}

#[test]
fn toc_and_ccd_data_tracks_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let data = payload(12);

    write(dir.path(), "t.bin", &sectors(&data, Form::Mode1, false));
    let d = open_any(&write(
        dir.path(),
        "t.toc",
        b"CD_ROM\nTRACK MODE1_RAW\nDATAFILE \"t.bin\"\n",
    ));
    assert!(user(&d, 0, 12) == data, "TOC MODE1_RAW");
    write(dir.path(), "u.bin", &sectors(&data, Form::Cooked, false));
    let d = open_any(&write(
        dir.path(),
        "u.toc",
        b"CD_ROM\nTRACK MODE1\nDATAFILE \"u.bin\"\n",
    ));
    assert!(user(&d, 0, 12) == data, "TOC MODE1");

    write(dir.path(), "c.img", &sectors(&data, Form::Mode2, false));
    let e = ccd_entry_text;
    let ccd = e(0, 1, 1, 4, 0) + &e(1, 1, 0xa2, 4, 12) + "[TRACK 1]\nMODE=2\nINDEX 1=0\n";
    let d = open_any(&write(dir.path(), "c.ccd", ccd.as_bytes()));
    assert_eq!(d.tracks[0].mode, "MODE2/2352");
    assert!(user(&d, 0, 12) == data, "CloneCD Mode 2");
}

#[cfg(feature = "audio")]
#[test]
fn nrg_and_chd_data_tracks_read_back() {
    use super::{
        chd::{ChdImage, track_line},
        nrg::{NrgBuilder, dao, dt},
    };
    let dir = tempfile::tempdir().unwrap();
    let data = payload(12);
    let body = sectors(&data, Form::Cooked, false);
    let lim = body.len() as i64;
    let mut nrg = NrgBuilder::new(body);
    nrg.chunk("DAOX", &dao(true, "", 1, 1, &[dt("", 2048, 0, 0, 0, lim)]));
    let d = open_any(&write(dir.path(), "n.nrg", &nrg.bytes()));
    assert_eq!(d.tracks[0].mode, "MODE1/2048");
    assert!(user(&d, 0, 12) == data, "Nero 2048");
    let place = Arc::new(d).user_data(1).unwrap().place();
    assert_eq!(place, Some((dir.path().join("n.nrg"), 0)));

    // A CHD stores every sector as a 2448-byte frame; a raw Mode 1 track keeps its header.
    let frames: Vec<u8> = sectors(&data, Form::Mode1, true);
    let img = ChdImage {
        frames,
        meta: vec![track_line(1, "MODE1_RAW", 12, 0, "NONE", 0)],
        ..Default::default()
    };
    let d = open_any(&write(dir.path(), "x.chd", &img.build()));
    assert_eq!(d.tracks[0].mode, "MODE1/2352");
    assert!(user(&d, 0, 12) == data, "CHD MODE1_RAW");
}

/// One track block of a test descriptor.
pub(crate) struct MdsTrack {
    pub(crate) mode: u8,
    pub(crate) point: u8,
    pub(crate) stored: u16,
    pub(crate) sub: bool,
    pub(crate) start: u32,
    pub(crate) offset: u64,
    /// `None`: no extra block, as on a DVD.
    pub(crate) extra: Option<(u32, u32)>,
}

/// An MDS descriptor: one session whose blocks are a lead-in entry and the tracks, all
/// stored in the .mdf named after the descriptor.
pub(crate) fn mds(medium: u16, session_end: u32, tracks: &[MdsTrack]) -> Vec<u8> {
    let blocks = tracks.len() + 1;
    let (session, track0) = (92usize, 92 + 24);
    let extra0 = track0 + blocks * 80;
    let footer = extra0 + tracks.len() * 8;
    let name = footer + 16;
    let mut b = vec![0u8; name + 6];
    b[..16].copy_from_slice(b"MEDIA DESCRIPTOR");
    b[16..18].copy_from_slice(&[1, 5]);
    b[18..20].copy_from_slice(&medium.to_le_bytes());
    b[20..22].copy_from_slice(&1u16.to_le_bytes());
    b[80..84].copy_from_slice(&(session as u32).to_le_bytes());
    b[session + 4..session + 8].copy_from_slice(&session_end.to_le_bytes());
    b[session + 8..session + 10].copy_from_slice(&1u16.to_le_bytes());
    b[session + 10] = blocks as u8;
    b[session + 11] = 1;
    b[session + 20..session + 24].copy_from_slice(&(track0 as u32).to_le_bytes());
    b[track0 + 4] = 0xa0; // the lead-in entry comes first, as the format writes it
    for (i, t) in tracks.iter().enumerate() {
        let at = track0 + (i + 1) * 80;
        b[at] = t.mode;
        b[at + 1] = if t.sub { 8 } else { 0 };
        b[at + 2] = if t.mode & 0x0f == 9 { 0x01 } else { 0x41 };
        b[at + 4] = t.point;
        if let Some((pregap, length)) = t.extra {
            let e = extra0 + i * 8;
            b[at + 12..at + 16].copy_from_slice(&(e as u32).to_le_bytes());
            b[e..e + 4].copy_from_slice(&pregap.to_le_bytes());
            b[e + 4..e + 8].copy_from_slice(&length.to_le_bytes());
        }
        b[at + 16..at + 18].copy_from_slice(&t.stored.to_le_bytes());
        b[at + 36..at + 40].copy_from_slice(&t.start.to_le_bytes());
        b[at + 40..at + 48].copy_from_slice(&t.offset.to_le_bytes());
        b[at + 48..at + 52].copy_from_slice(&1u32.to_le_bytes());
        b[at + 52..at + 56].copy_from_slice(&(footer as u32).to_le_bytes());
    }
    b[footer..footer + 4].copy_from_slice(&(name as u32).to_le_bytes());
    b[name..name + 5].copy_from_slice(b"*.mdf");
    b
}

#[test]
fn an_mds_footer_with_a_separator_in_its_extension_is_refused_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let track = MdsTrack {
        mode: 0xaa,
        point: 1,
        stored: 2048,
        sub: false,
        start: 0,
        offset: 0,
        extra: Some((0, 10)),
    };
    let mut desc = mds(0x01, 10, &[track]);
    let name = desc.len() - 6;
    desc[name..name + 5].copy_from_slice(b"*.m/f");
    let sheet = write(dir.path(), "cd.mds", &desc);
    assert!(Disc::open(Arc::new(StdFs), &sheet).is_err());
}

#[cfg(feature = "audio")]
#[test]
fn an_mds_cd_with_audio_and_data_opens_through_either_file() {
    use super::util::tone;
    use crate::{SECTOR_BYTES, Stream};
    let dir = tempfile::tempdir().unwrap();
    let pcm = tone(0, 75, 330.0);
    let data = payload(30);
    let mut mdf = pcm.clone();
    mdf.extend_from_slice(&vec![0u8; 150 * SECTOR_BYTES as usize]); // track 2's pregap
    mdf.extend_from_slice(&sectors(&data, Form::Mode1, false));
    write(dir.path(), "cd.mdf", &mdf);
    let sb = SECTOR_BYTES as u16;
    let desc = mds(
        0x01,
        255,
        &[
            MdsTrack {
                mode: 0xa9,
                point: 1,
                stored: sb,
                sub: false,
                start: 0,
                offset: 0,
                extra: Some((150, 75)),
            },
            MdsTrack {
                mode: 0xaa,
                point: 2,
                stored: sb,
                sub: false,
                start: 225,
                offset: 75 * sb as u64,
                extra: Some((150, 30)),
            },
        ],
    );
    let sheet = write(dir.path(), "cd.mds", &desc);
    for p in [sheet.clone(), dir.path().join("cd.mdf")] {
        let d = Arc::new(Disc::open_audio(Arc::new(StdFs), &p).unwrap());
        assert_eq!(d.format, "mds", "{}", p.display());
        let t: Vec<_> = d
            .tracks
            .iter()
            .map(|t| (t.number, t.audio, t.pregap, t.start, t.end))
            .collect();
        assert_eq!(t, vec![(1, true, 0, 0, 75), (2, false, 75, 225, 255)]);
        let s = Stream::new(d.clone(), Some(&[1]), 1, false).unwrap();
        let mut got = vec![0u8; s.size() as usize];
        s.read_at(&mut got, 0).unwrap();
        assert!(got == pcm, "track 1's audio differs");
        assert!(user(&d, 225, 30) == data, "track 2's data differs");
    }
}

/// A tiny ISO 9660 file system holding `HELLO.TXT`, as 2048-byte sectors.
pub(super) fn iso_with_hello() -> Vec<u8> {
    let mut img = vec![0u8; 40 * U];
    let record = |name: &str, lba: u32, size: u32, dir: bool| {
        let mut l = 33 + name.len();
        l += l % 2;
        let mut r = vec![0u8; l];
        r[0] = l as u8;
        r[2..6].copy_from_slice(&lba.to_le_bytes());
        r[6..10].copy_from_slice(&lba.to_be_bytes());
        r[10..14].copy_from_slice(&size.to_le_bytes());
        r[14..18].copy_from_slice(&size.to_be_bytes());
        r[25] = if dir { 2 } else { 0 };
        r[32] = name.len() as u8;
        r[33..33 + name.len()].copy_from_slice(name.as_bytes());
        r
    };
    img[16 * U] = 1;
    img[16 * U + 1..16 * U + 6].copy_from_slice(b"CD001");
    img[16 * U + 156..16 * U + 190].copy_from_slice(&record("\0", 20, U as u32, true)[..34]);
    img[17 * U] = 255;
    img[17 * U + 1..17 * U + 6].copy_from_slice(b"CD001");
    let hello = record("HELLO.TXT;1", 30, 5, false);
    img[20 * U..20 * U + hello.len()].copy_from_slice(&hello);
    img[30 * U..30 * U + 5].copy_from_slice(b"hello");
    img
}

/// witty-isofs reading a data track's user data.
struct Track1(UserData);

impl witty_isofs::Image for Track1 {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        let off = u64::try_from(offset)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "negative offset"))?;
        ReadAt::read_at(&self.0, buf, off)
    }
}

pub(super) fn read_hello(d: Disc, track: i64) -> Vec<u8> {
    let d = Arc::new(d);
    let ud = d.user_data(track).expect("a data track");
    let len = ud.len();
    let fs = witty_isofs::Disc::from_image("in-image", Track1(ud), len).unwrap();
    let (b, err) = fs.read_file("HELLO.TXT", 100);
    err.unwrap();
    b
}

#[test]
fn a_file_system_reads_from_inside_any_image() {
    let dir = tempfile::tempdir().unwrap();
    let iso = iso_with_hello();
    // A Mode 2 BIN/CUE, as a video or mixed-mode CD is stored.
    write(dir.path(), "v.bin", &sectors(&iso, Form::Mode2, false));
    let d = open_any(&write(
        dir.path(),
        "v.cue",
        b"FILE \"v.bin\" BINARY\nTRACK 01 MODE2/2352\nINDEX 01 00:00:00\n",
    ));
    assert_eq!(read_hello(d, 1), b"hello", "Mode 2 BIN/CUE");
    // An MDS DVD: one 2048-byte track and no extra block; the session's end gives its length.
    write(dir.path(), "dvd.mdf", &iso);
    let n = (iso.len() / U) as u32;
    let desc = mds(
        0x10,
        n,
        &[MdsTrack {
            mode: 0x02,
            point: 1,
            stored: U as u16,
            sub: false,
            start: 0,
            offset: 0,
            extra: None,
        }],
    );
    let d = open_any(&write(dir.path(), "dvd.mds", &desc));
    assert_eq!(d.tracks[0].end, i64::from(n));
    assert_eq!(read_hello(d, 1), b"hello", "MDS DVD");
    // A bare ISO.
    let d = open_any(&write(dir.path(), "plain.iso", &iso));
    assert_eq!(read_hello(d, 1), b"hello", "bare ISO");
    // A raw Mode 1 image, opened through its CloneCD sheet.
    write(dir.path(), "r.img", &sectors(&iso, Form::Mode1, false));
    let e = ccd_entry_text;
    let ccd = e(0, 1, 1, 4, 0) + &e(1, 1, 0xa2, 4, n as i64);
    let d = open_any(&write(dir.path(), "r.ccd", ccd.as_bytes()));
    assert_eq!(read_hello(d, 1), b"hello", "CloneCD");
}

/// The disk, with one more file: a dual-layer DVD's worth of zeros but for a mark at its end.
struct HugeFs {
    name: PathBuf,
}

const HUGE_SECTORS: i64 = 4_000_000;

struct Huge;

impl ReadAt for Huge {
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        let len = (HUGE_SECTORS * U as i64) as u64;
        if off >= len {
            return Ok(0);
        }
        let n = buf.len().min((len - off) as usize);
        let last = len - U as u64;
        for (i, b) in buf[..n].iter_mut().enumerate() {
            *b = if off + i as u64 >= last { 0xee } else { 0 };
        }
        Ok(n)
    }
}

impl Fs for HugeFs {
    fn stat(&self, path: &Path) -> io::Result<Meta> {
        if path == self.name {
            return Ok(Meta {
                is_file: true,
                len: (HUGE_SECTORS * U as i64) as u64,
                ..Meta::default()
            });
        }
        StdFs.stat(path)
    }
    fn lstat(&self, path: &Path) -> io::Result<Meta> {
        self.stat(path)
    }
    fn open(&self, path: &Path) -> io::Result<Src> {
        if path == self.name {
            return Ok(Arc::new(Huge));
        }
        StdFs.open(path)
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<Entry>> {
        StdFs.read_dir(path)
    }
    fn real_path(&self, path: &Path) -> io::Result<PathBuf> {
        if path == self.name {
            return Ok(path.to_path_buf());
        }
        StdFs.real_path(path)
    }
}

#[test]
fn a_data_track_far_longer_than_a_cd_is_read_to_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let fs = Arc::new(HugeFs {
        name: dir.path().join("dvd.bin"),
    });
    let cue = write(
        dir.path(),
        "dvd.cue",
        b"FILE \"dvd.bin\" BINARY\nTRACK 01 MODE1/2048\nINDEX 01 00:00:00\n",
    );
    let d = Disc::open(fs, &cue).unwrap();
    assert!(HUGE_SECTORS > MAX_SECTORS);
    assert_eq!(d.tracks[0].end, HUGE_SECTORS);
    let mut b = vec![0u8; U];
    d.read_user_data(HUGE_SECTORS - 1, &mut b).unwrap();
    assert!(b.iter().all(|&c| c == 0xee), "the last sector differs");
}
