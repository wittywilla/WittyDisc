// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Cue sheets and the discs built from them: tracks, indexes, gaps, CD-TEXT, ids and streams.

use super::util::*;
use crate::{
    ErrorKind, HIDDEN_TRACK_NUMBER, MAX_LOOPS, SAMPLE_RATE, SECTOR_BYTES, SECTOR_SAMPLES,
    SESSION_GAP, Stream, Toc, Track,
    cdtext::sheet_text,
    cue::parse_msf,
    fs::StdFs,
    sheet_files,
    stream::{DEEMPH_A1, DEEMPH_B0, DEEMPH_B1},
};
use std::{f64::consts::PI, path::PathBuf, sync::Arc};
use tempfile::TempDir;

const SB: usize = SECTOR_BYTES as usize;

#[test]
fn music_brainz_id() {
    // The worked example on MusicBrainz's page about disc ids.
    let got = Toc {
        first: 1,
        last: 6,
        lead_out: 95462,
        offsets: vec![150, 15363, 32314, 46592, 63414, 80489],
    };
    assert_eq!(got.music_brainz_id(), "49HHV7Eb8UKF3aQiNmu1GR8vKTY-");
    // Their CD-Extra: seven audio tracks, a data session after an 11400-sector gap.
    let mut d = empty_disc();
    let offs = [150, 14109, 33586, 53077, 65781, 77892, 99174];
    for (i, &o) in offs.iter().enumerate() {
        let end = if i + 1 < offs.len() {
            offs[i + 1] - 150
        } else {
            125824 - SESSION_GAP
        };
        d.tracks.push(Track {
            number: i as i64 + 1,
            audio: true,
            start: o - 150,
            pregap: o - 150,
            end,
            ..Track::default()
        });
    }
    d.tracks.push(Track {
        number: 8,
        start: 125824,
        pregap: 125824,
        end: 200000,
        ..Track::default()
    });
    let toc = d.toc();
    assert!(toc.last == 7 && toc.lead_out == 114574, "toc = {toc:?}");
    assert_eq!(toc.music_brainz_id(), "BPnh1KU.hea1C.KMYWLGZkHJr0w-");
}

#[test]
fn cddb_id() {
    let toc = Toc {
        first: 1,
        last: 2,
        lead_out: 75 * 60 + 150,
        offsets: vec![150, 75 * 30 + 150],
    };
    // Seconds at the tracks: 2 and 32, digits 2+3+2=7; length 60; 2 tracks.
    assert_eq!(toc.cddb_id(), "07003c02");
}

#[test]
fn parse_msf_reads_sectors() {
    assert_eq!(parse_msf("01:02:03"), Some(62 * 75 + 3));
    for bad in ["", "1:2", "aa:bb:cc", "00:00:75", "-1:00:00"] {
        assert_eq!(parse_msf(bad), None, "{bad:?} should not parse");
    }
}

/// The generated test disc: three tracks of one unbroken tone with a 2-second pregap before track
/// 2, whose audio carries on through it.
fn cue_disc() -> (TempDir, PathBuf, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let pcm = tone(0, 1500, 440.0);
    write(dir.path(), "Album.bin", &pcm);
    let cue = r#"REM GENRE "Test Tones"
REM DATE 2026
PERFORMER "The Generators"
TITLE "Test Pressing"
FILE "Album.bin" BINARY
  TRACK 01 AUDIO
    TITLE "One"
    PERFORMER "A Sine"
    FLAGS DCP
    ISRC USTST2600001
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Two"
    INDEX 00 00:06:00
    INDEX 01 00:08:00
    INDEX 02 00:10:00
  TRACK 03 AUDIO
    TITLE "Three"
    FLAGS PRE
    INDEX 01 00:15:00
"#;
    let path = write(dir.path(), "Album.cue", cue.as_bytes());
    (dir, path, pcm)
}

#[test]
fn open_cue() {
    let (_dir, path, _) = cue_disc();
    let d = open(&path).unwrap();
    assert!(
        d.format == "cue"
            && d.text.title == "Test Pressing"
            && d.text.performer == "The Generators"
            && d.genre == "Test Tones"
            && d.date == "2026",
        "disc = {d:?}"
    );
    assert_eq!(d.tracks.len(), 3, "tracks = {:?}", d.tracks);
    let want = [
        (0, 0, 6 * 75),
        (6 * 75, 8 * 75, 15 * 75),
        (15 * 75, 15 * 75, 1500),
    ];
    for (i, w) in want.iter().enumerate() {
        let tr = &d.tracks[i];
        assert_eq!((tr.pregap, tr.start, tr.end), *w, "track {}", i + 1);
    }
    let t1 = &d.tracks[0];
    assert!(
        t1.copy_allowed
            && t1.isrc == "USTST2600001"
            && t1.text.title == "One"
            && t1.text.performer == "A Sine",
        "track 1 = {t1:?}"
    );
    assert!(d.tracks[2].pre_emphasis, "track 3 should be pre-emphasised");
    let idx = &d.tracks[1].indexes;
    assert!(
        idx.len() == 1 && idx[0].number == 2 && idx[0].lba == 10 * 75,
        "indexes = {idx:?}"
    );
    let offs = d.toc().offsets;
    assert!(offs[0] == 150 && offs[1] == 8 * 75 + 150, "toc = {offs:?}");
}

#[test]
fn whole_disc_is_the_image() {
    let (_dir, path, pcm) = cue_disc();
    let d = open_arc(&path);
    let s = Stream::new(d, None, 1, false).unwrap();
    assert!(
        read_all(&s) == pcm,
        "the whole-disc stream differs from the image: the joins aren't seamless"
    );
    // Any range at all, including part way through a sample.
    for (at, n) in [
        (0, 1),
        (3, 5),
        (1000, 4097),
        (2352 * 450 - 3, 9),
        (s.size() - 2, 2),
    ] {
        let mut b = vec![0u8; n as usize];
        s.read_at(&mut b, at).unwrap();
        assert!(
            b == pcm[at as usize..(at + n) as usize],
            "range {at} {n} differs"
        );
    }
}

#[test]
fn program_order() {
    let (_dir, path, pcm) = cue_disc();
    let d = open_arc(&path);
    let s = Stream::new(d.clone(), Some(&[3, 1]), 2, false).unwrap();
    let three = &pcm[15 * 75 * SB..];
    let one = &pcm[..6 * 75 * SB];
    let want = [three, one, three, one].concat();
    assert!(
        read_all(&s) == want,
        "the program isn't the tracks in order"
    );
    assert!(
        Stream::new(d, Some(&[9]), 1, false).is_err(),
        "a track that isn't there should be refused"
    );
}

#[test]
fn rip_api() {
    let (_dir, path, pcm) = cue_disc();
    let d = open_arc(&path);
    // Track 3 is flagged pre-emphasis, and a rip keeps it as it is on the disc.
    let s = Stream::track(d.clone(), 3).unwrap();
    assert!(read_all(&s) == pcm[15 * 75 * SB..], "track 3 differs");
    let r = Stream::range(d.clone(), 450, 600).unwrap(); // track 2's pregap
    assert!(
        read_all(&r) == pcm[450 * SB..600 * SB],
        "the run of sectors differs"
    );
    assert!(
        Stream::range(d, 5, 2).is_err(),
        "a backwards run should be refused"
    );
}

#[test]
fn wav() {
    let (_dir, path, pcm) = cue_disc();
    let s = Stream::new(open_arc(&path), None, 1, false).unwrap();
    let w = s.wav(588);
    let mut b = vec![0u8; w.size() as usize];
    assert_eq!(w.read_at(&mut b, 0).unwrap(), b.len());
    assert!(
        &b[..4] == b"RIFF"
            && u32::from_le_bytes(b[40..44].try_into().unwrap()) as usize == pcm.len() - SB,
        "header {:x?}",
        &b[..44]
    );
    assert!(b[44..] == pcm[SB..], "the WAV's samples differ");
}

/// Swaps every pair of bytes.
fn swapped(pcm: &[u8]) -> Vec<u8> {
    let mut b = pcm.to_vec();
    for c in b.chunks_exact_mut(2) {
        c.swap(0, 1);
    }
    b
}

/// A file read backwards is many times rougher; the guess must correct it.
#[test]
fn byte_order_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = tone(0, 800, 440.0);
    write(dir.path(), "x.bin", &swapped(&pcm));
    let cue = write(
        dir.path(),
        "x.cue",
        b"FILE \"x.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    let d = open_arc(&cue);
    let s = Stream::new(d.clone(), None, 1, false).unwrap();
    assert!(read_all(&s) == pcm, "big-endian audio wasn't turned round");
    assert!(has_warning(&d, "byte-order"), "warnings = {:?}", d.warnings);
    // MOTOROLA says so itself.
    let cue2 = write(
        dir.path(),
        "y.cue",
        b"FILE \"x.bin\" MOTOROLA\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    let d2 = open_arc(&cue2);
    let s2 = Stream::new(d2.clone(), None, 1, false).unwrap();
    assert!(
        read_all(&s2) == pcm && !has_warning(&d2, "byte-order"),
        "MOTOROLA should be read as big-endian, with nothing to report"
    );
}

#[test]
fn hidden_track() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "h.bin", &tone(0, 1000, 440.0));
    let cue = write(
        dir.path(),
        "h.cue",
        b"FILE \"h.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 00 00:00:00\nINDEX 01 00:05:00\nTRACK 02 AUDIO\nINDEX 01 00:10:00\n",
    );
    let d = open_arc(&cue);
    assert!(
        d.hidden_track && d.tracks[0].pregap == 0 && d.tracks[0].start == 375,
        "hidden = {}, track 1 = {:?}",
        d.hidden_track,
        d.tracks[0]
    );
    let s = Stream::new(d, Some(&[HIDDEN_TRACK_NUMBER]), 1, false).unwrap();
    assert_eq!(s.samples(), 375 * SECTOR_SAMPLES);
    // The same layout with a silent pregap is no hidden track.
    let mut pcm = tone(0, 1000, 440.0);
    pcm[..375 * SB].fill(0);
    write(dir.path(), "s.bin", &pcm);
    let cue2 = write(
        dir.path(),
        "s.cue",
        b"FILE \"s.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 00 00:00:00\nINDEX 01 00:05:00\n",
    );
    assert!(
        !open(&cue2).unwrap().hidden_track,
        "silence isn't a hidden track"
    );
}

#[test]
fn mixed_mode_and_extra() {
    let dir = tempfile::tempdir().unwrap();
    let data: Vec<u8> = [0u8, 1, 2, 3].repeat(300 * SB / 4);
    write(dir.path(), "m.bin", &[data, tone(0, 750, 440.0)].concat());
    let cue = write(
        dir.path(),
        "m.cue",
        b"FILE \"m.bin\" BINARY\nTRACK 01 MODE1/2352\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nPREGAP 00:02:00\nINDEX 01 00:04:00\n",
    );
    let d = open_arc(&cue);
    assert!(
        d.tracks.len() == 2 && !d.tracks[0].audio && d.tracks[1].audio,
        "tracks = {:?}",
        d.tracks
    );
    assert!(has_warning(&d, "data-track"), "warnings = {:?}", d.warnings);
    let t2 = &d.tracks[1];
    assert!(
        t2.pregap == 300 && t2.start == 450 && t2.end == 1200,
        "track 2 = {t2:?}"
    );
    let s = Stream::new(d.clone(), None, 1, false).unwrap();
    assert_eq!(
        s.samples(),
        900 * SECTOR_SAMPLES,
        "the data track must not be in the stream"
    );
    let got = read_all(&s);
    assert!(
        got[..150 * SB].iter().all(|&b| b == 0),
        "the generated pregap should be silent"
    );
    assert!(
        got[150 * SB..] == tone(0, 750, 440.0),
        "the audio after the pregap differs"
    );
    // Only data: a clear refusal.
    let cue2 = write(
        dir.path(),
        "d.cue",
        b"FILE \"m.bin\" BINARY\nTRACK 01 MODE1/2352\nINDEX 01 00:00:00\n",
    );
    let err = open(&cue2).unwrap_err();
    assert!(err.kind() == ErrorKind::NoAudio, "err = {err}");
}

#[test]
fn multi_file_cue_with_gap_in_previous_file() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "01.wav", &wav_file(&tone(0, 450, 440.0)));
    write(
        dir.path(),
        "02.wav",
        &wav_file(&tone(450 * SECTOR_SAMPLES, 300, 440.0)),
    );
    let cue = write(
        dir.path(),
        "two.cue",
        br#"TITLE "Two Files"
FILE "01.wav" WAVE
  TRACK 01 AUDIO
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    INDEX 00 00:05:00
FILE "02.wav" WAVE
    INDEX 01 00:00:00
"#,
    );
    let d = open_arc(&cue);
    let t2 = &d.tracks[1];
    assert!(
        t2.pregap == 375 && t2.start == 450 && t2.end == 750,
        "track 2 = {t2:?}"
    );
    let s = Stream::new(d, None, 1, false).unwrap();
    assert!(
        read_all(&s) == tone(0, 750, 440.0),
        "two files should join without a seam"
    );
}

#[test]
fn wav_that_is_not_cd_audio_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = wav_file(&tone(0, 100, 440.0));
    w[24..28].copy_from_slice(&48000u32.to_le_bytes());
    write(dir.path(), "a.wav", &w);
    let cue = write(
        dir.path(),
        "a.cue",
        b"FILE \"a.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    let err = open(&cue).unwrap_err();
    assert!(err.kind() == ErrorKind::Unsupported, "err = {err}");
}

#[test]
fn sheet_cant_leave_its_folder() {
    let root = tempfile::tempdir().unwrap();
    let inner = root.path().join("inner");
    std::fs::create_dir(&inner).unwrap();
    let secret = tone(0, 200, 440.0);
    write(root.path(), "secret.bin", &secret);
    let abs = root
        .path()
        .join("secret.bin")
        .to_string_lossy()
        .into_owned();
    for name in [
        "../secret.bin",
        r"..\secret.bin",
        abs.as_str(),
        "/etc/passwd",
        r"C:\Windows\win.ini",
    ] {
        let cue = write(
            &inner,
            "c.cue",
            format!("FILE \"{name}\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n").as_bytes(),
        );
        assert!(
            open(&cue).is_err(),
            "{name:?} opened a file outside the sheet's folder"
        );
    }
    // The same name beside the sheet is what was meant.
    write(&inner, "secret.bin", &secret);
    let cue = write(
        &inner,
        "c.cue",
        b"FILE \"../secret.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    open(&cue).unwrap();
}

#[test]
fn truncated_image() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "t.bin", &tone(0, 500, 440.0));
    let cue = write(
        dir.path(),
        "t.cue",
        b"FILE \"t.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 01 00:05:00\nTRACK 03 AUDIO\nINDEX 01 00:20:00\n",
    );
    let d = open(&cue).unwrap();
    assert!(
        d.tracks.len() == 2 && d.tracks[1].end == 500,
        "tracks = {:?}",
        d.tracks
    );
    assert!(
        has_warning(&d, "truncated-tracks"),
        "warnings = {:?}",
        d.warnings
    );
}

#[test]
fn noise_and_dts_are_called_out() {
    let dir = tempfile::tempdir().unwrap();
    let noise = XorShift::new(12).bytes(800 * SB);
    write(dir.path(), "n.bin", &noise);
    let cue = write(
        dir.path(),
        "n.cue",
        b"FILE \"n.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    assert_eq!(open(&cue).unwrap().problem, "noise");
    let mut dts = noise.clone();
    let mut i = 0;
    while i + 4 < dts.len() {
        dts[i..i + 4].copy_from_slice(&[0xfe, 0x7f, 0x01, 0x80]);
        i += 2048;
    }
    write(dir.path(), "d.bin", &dts);
    let cue = write(
        dir.path(),
        "d.cue",
        b"FILE \"d.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    assert_eq!(open(&cue).unwrap().problem, "dts");
}

#[test]
fn raw_audio_image() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "music.iso", &tone(0, 900, 440.0));
    let d = open(&p).unwrap();
    assert!(
        d.format == "raw"
            && d.tracks.len() == 1
            && d.tracks[0].end == 900
            && has_warning(&d, "no-sheet"),
        "disc = {d:?}"
    );
    // A data disc isn't audio, whatever its size: it opens as one data track, and not for music.
    let mut data = vec![0u8; 900 * SB];
    data[16 * 2048..16 * 2048 + 6].copy_from_slice(b"\x01CD001");
    let iso = write(dir.path(), "data.iso", &data);
    let err = open(&iso).unwrap_err();
    assert!(err.kind() == ErrorKind::NoAudio, "err = {err}");
    let d = crate::Disc::open(std::sync::Arc::new(crate::fs::StdFs), &iso).unwrap();
    assert!(
        d.format == "iso" && d.tracks.len() == 1 && !d.tracks[0].audio,
        "disc = {d:?}"
    );
    // Noise of the right size isn't either.
    let data = XorShift::new(12).bytes(900 * SB);
    let err = open(&write(dir.path(), "rand.bin", &data)).unwrap_err();
    assert!(err.kind() == ErrorKind::NotCd, "err = {err}");
    // Wrong size.
    let err = open(&write(dir.path(), "short.iso", &[0u8; 100])).unwrap_err();
    assert!(err.kind() == ErrorKind::NotCd, "err = {err}");
}

#[test]
fn cue_text_encodings() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "e.bin", &tone(0, 300, 440.0));
    let body =
        b"TITLE \"Caf\xe9 \x96 Live\"\nFILE \"e.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n";
    assert_eq!(
        open(&write(dir.path(), "win.cue", body))
            .unwrap()
            .text
            .title,
        "Café – Live",
        "Windows text"
    );
    let u8 = "\u{feff}TITLE \"日本語\"\nFILE \"e.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n";
    assert_eq!(
        open(&write(dir.path(), "u8.cue", u8.as_bytes()))
            .unwrap()
            .text
            .title,
        "日本語",
        "UTF-8 text"
    );
    let mut u16 = vec![0xff, 0xfe];
    for r in "TITLE \"Ä\"\r\nFILE \"e.bin\" BINARY\r\nTRACK 01 AUDIO\r\nINDEX 01 00:00:00\r\n"
        .encode_utf16()
    {
        u16.extend_from_slice(&r.to_le_bytes());
    }
    assert_eq!(
        open(&write(dir.path(), "u16.cue", &u16))
            .unwrap()
            .text
            .title,
        "Ä",
        "UTF-16 text"
    );
}

#[test]
fn cd_text_file() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "x.bin", &tone(0, 800, 440.0));
    let packs = [
        make_packs(
            0x80,
            &["Long Disc Title Over Packs", "First Song", "Second Song"],
        ),
        make_packs(0x81, &["An Artist", "\t", "Other Artist"]),
    ]
    .concat();
    write(dir.path(), "x.cdt", &packs);
    let cue = write(dir.path(), "x.cue", b"FILE \"x.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 01 00:05:00\n");
    let d = open(&cue).unwrap();
    assert!(
        d.text.title == "Long Disc Title Over Packs" && d.text.performer == "An Artist",
        "disc text = {:?}",
        d.text
    );
    assert!(
        d.tracks[0].text.title == "First Song" && d.tracks[1].text.title == "Second Song",
        "tracks = {:?}",
        d.tracks
    );
    assert!(
        d.tracks[0].text.performer == "An Artist" && d.tracks[1].text.performer == "Other Artist",
        "performers = {:?} {:?}",
        d.tracks[0].text,
        d.tracks[1].text
    );
    // A pack with a bad checksum is ignored rather than believed.
    let mut bad = make_packs(0x80, &["Bad"]);
    bad[5] ^= 0xff;
    let mut e = empty_disc();
    assert!(
        e.parse_cd_text(&bad) == 0 && e.text.title.is_empty(),
        "a damaged pack was believed"
    );
}

#[test]
fn cdg_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "k.bin", &tone(0, 400, 440.0));
    let mut cdg = vec![0u8; 400 * 96];
    cdg[0] = 0x09;
    cdg[1] = 1;
    write(dir.path(), "k.cdg", &cdg);
    let cue = write(
        dir.path(),
        "k.cue",
        b"FILE \"k.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    let d = open(&cue).unwrap();
    assert!(d.has_graphics, "no graphics found");
    let b = d.read_graphics(0, 2).unwrap();
    assert!(
        b.len() == 192 && b[0] == 9 && b[1] == 1,
        "graphics = {:x?}",
        &b[..4]
    );
}

/// The pre-emphasis correction must match the standard's curve.
#[test]
fn deemphasis_curve() {
    let fs = SAMPLE_RATE as f64;
    for f in [
        20.0, 100.0, 1000.0, 3000.0, 5000.0, 10000.0, 15000.0, 20000.0,
    ] {
        let w = 2.0 * PI * f / fs;
        // H(z) = (b0 + b1 z^-1) / (1 + a1 z^-1)
        let (nr, ni) = (DEEMPH_B0 + DEEMPH_B1 * w.cos(), -DEEMPH_B1 * w.sin());
        let (dr, di) = (1.0 + DEEMPH_A1 * w.cos(), -DEEMPH_A1 * w.sin());
        let got = 10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10();
        let o = 2.0 * PI * f;
        let (t1, t2): (f64, f64) = (50e-6, 15e-6);
        let want = 10.0 * ((1.0 + o * o * t2 * t2) / (1.0 + o * o * t1 * t1)).log10();
        assert!(
            (got - want).abs() <= 0.15,
            "{f:.0} Hz: {got:.2} dB, the standard says {want:.2} dB"
        );
    }
}

#[test]
fn deemphasis_applies_and_is_stateless() {
    let (_dir, path, pcm) = cue_disc();
    let s = Stream::new(open_arc(&path), None, 1, true).unwrap();
    let got = read_all(&s);
    let split = 15 * 75 * SB;
    assert!(
        got[..split] == pcm[..split],
        "tracks without the flag must be untouched"
    );
    assert!(
        got[split..] != pcm[split..],
        "the flagged track wasn't corrected"
    );
    // Reading from the middle gives the same samples as reading through.
    let at = 17 * 75 * SB + 1000;
    let mut part = vec![0u8; 40000];
    s.read_at(&mut part, at as i64).unwrap();
    assert!(
        part == got[at..at + part.len()],
        "seeking changes the corrected samples"
    );
}

/// Waits on the FLAC owner's encoder (`flac::enc::write_flac`).
#[test]
fn flac_frame_header_and_speed() {
    let (_dir, path, _) = cue_disc();
    let s = Stream::new(open_arc(&path), None, 1, false).unwrap();
    let mut out = Vec::new();
    s.write_flac(&mut out, 0).unwrap();
    assert!(
        &out[..4] == b"fLaC" && out[4] == 0x80 && out[42] == 0xff && out[43] == 0xf8,
        "head {:x?}",
        &out[..48]
    );
    assert!(
        (out.len() as i64) < s.size(),
        "no smaller than PCM: {} of {}",
        out.len(),
        s.size()
    );
    // Starting later shortens the stream's own idea of its length.
    let mut later = Vec::new();
    s.write_flac(&mut later, s.samples() / 2).unwrap();
    let total = u64::from_be_bytes(later[18..26].try_into().unwrap()) & ((1 << 36) - 1);
    assert_eq!(total as i64, s.samples() - s.samples() / 2);
}

// The old server's rows, which the engine now answers for.

/// BIM-234: a rip whose sheet names compressed audio per track is songs, not an image; one
/// compressed file for the whole disc is an image, and so is a sheet whose files are missing.
#[test]
fn sheet_files_per_track_compressed_audio_is_songs() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "01.flac", b"fLaC");
    write(dir.path(), "02.flac", b"fLaC");
    let fs = StdFs;
    let songs = write(
        dir.path(),
        "songs.cue",
        b"FILE \"01.flac\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nFILE \"02.flac\" WAVE\nTRACK 02 AUDIO\nINDEX 01 00:00:00\n",
    );
    assert_eq!(
        sheet_files(&fs, &songs),
        (Vec::new(), false),
        "per-track FLAC is songs"
    );
    let whole =
        write(dir.path(), "whole.cue", b"FILE \"01.flac\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 01 01:00:00\n");
    assert_eq!(
        sheet_files(&fs, &whole),
        (vec![dir.path().join("01.flac")], true),
        "one FLAC for the disc is an image"
    );
    let missing = write(
        dir.path(),
        "gone.cue",
        b"FILE \"gone.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    assert_eq!(
        sheet_files(&fs, &missing),
        (Vec::new(), true),
        "missing files still make an image"
    );
    let none = write(dir.path(), "notes.cue", b"REM just notes\n");
    assert_eq!(
        sheet_files(&fs, &none),
        (Vec::new(), false),
        "a sheet naming nothing isn't an image"
    );
    // A .ccd, .nrg or .chd holds its own audio; anything else isn't an image.
    assert_eq!(
        sheet_files(&fs, &dir.path().join("x.chd")),
        (Vec::new(), true)
    );
    assert_eq!(
        sheet_files(&fs, &dir.path().join("x.txt")),
        (Vec::new(), false)
    );
}

/// BIM-234: a sheet's names are resolved beside it in any letter case, never outside, and a .toc's
/// FILE lines too.
#[test]
fn sheet_files_resolved_beside() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "Disc.BIN", &[0u8; 16]);
    let fs = StdFs;
    // On a disk that ignores case the name comes back as the sheet spells it.
    let found = |files: Vec<PathBuf>| {
        files.len() == 1 && files[0].parent() == Some(dir.path()) && files[0].exists()
    };
    let cue = write(
        dir.path(),
        "a.cue",
        b"FILE \"C:\\Rips\\disc.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    let (files, image) = sheet_files(&fs, &cue);
    assert!(image && found(files));
    let toc = write(
        dir.path(),
        "a.toc",
        b"CD_DA\nTRACK AUDIO\nAUDIOFILE \"../disc.bin\" 0\n",
    );
    let (files, image) = sheet_files(&fs, &toc);
    assert!(image && found(files));
}

/// BIM-235: sheet text is a byte-order mark's encoding, then UTF-8, else Windows Western.
#[test]
fn sheet_text_encodings() {
    assert_eq!(sheet_text(b"plain"), "plain");
    assert_eq!(sheet_text("\u{feff}é".as_bytes()), "é");
    assert_eq!(sheet_text(b"\xef\xbb\xbfa\xffb"), "a\u{fffd}b");
    assert_eq!(sheet_text(b"\xfe\xff\x00A\xd8\x3d\xde\x00"), "A\u{1f600}");
    assert_eq!(sheet_text(b"\xff\xfeA\x00\x00\xdc"), "A\u{fffd}");
    assert_eq!(sheet_text(b"\x80\x81\xe9"), "€\u{fffd}é");
}

/// BIM-236/237: a program repeats up to MAX_LOOPS times, and asking for none plays it once.
#[test]
fn program_loops() {
    let (_dir, path, pcm) = cue_disc();
    let d = open_arc(&path);
    assert!(
        Stream::new(d.clone(), Some(&[1]), MAX_LOOPS + 1, false).is_err(),
        "too many loops"
    );
    let s = Stream::new(d.clone(), Some(&[1]), 0, false).unwrap();
    assert_eq!(s.samples(), 6 * 75 * SECTOR_SAMPLES);
    let s = Stream::new(d.clone(), Some(&[2]), 3, false).unwrap();
    let two = &pcm[8 * 75 * SB..15 * 75 * SB];
    assert!(read_all(&s) == [two, two, two].concat());
    assert!(
        Stream::new(d.clone(), Some(&vec![1; 400]), 1, false).is_err(),
        "a program can't be that long"
    );
    assert!(
        Stream::new(d, Some(&[]), 1, false).is_err(),
        "an empty program"
    );
    // Reads past the end give nothing, and a read across it stops there.
    let mut b = [0u8; 8];
    assert_eq!(s.read_at(&mut b, s.size()).unwrap(), 0);
    assert_eq!(s.read_at(&mut b, s.size() - 3).unwrap(), 3);
    assert!(s.read_at(&mut b, -1).is_err());
}

/// BIM-240: the table of contents and its lookup string, and the facts a check reports.
#[test]
fn toc_lookup_and_facts() {
    let (_dir, path, _) = cue_disc();
    let d = open(&path).unwrap();
    let toc = d.toc();
    assert_eq!(toc.lookup_string(), "1+3+1650+150+750+1275");
    assert_eq!(toc.music_brainz_id().len(), 28);
    let f = d.facts();
    assert!(
        f.disc_id == toc.music_brainz_id()
            && f.toc == toc.lookup_string()
            && f.duration_sec == 20.0,
        "facts = {f:?}"
    );
    let r = d.check(None);
    assert!(
        r.audio_tracks == 3 && r.sectors == 1500 && r.unreadable == 0,
        "report = {r:?}"
    );
    assert_eq!(r.summary, "no problems found");
    let mut calls = 0;
    let mut stop = |_: f64| {
        calls += 1;
        false
    };
    assert_eq!(d.check(Some(&mut stop)).summary, "stopped before the end");
    assert_eq!(calls, 1);
    assert!(d.is_silent_range(1500, 1600) && !d.is_silent_range(0, 10));
    assert_eq!(Toc::default().music_brainz_id(), "");
    assert_eq!(Toc::default().cddb_id(), "");
    let _ = Arc::new(d);
}

/// The player's read by LBA gives the same samples as a stream of the whole disc.
#[test]
fn read_sectors_matches_the_whole_disc_stream() {
    let (_dir, path, pcm) = cue_disc_for_sectors();
    let disc = std::sync::Arc::new(
        crate::Disc::open(std::sync::Arc::new(crate::fs::StdFs), &path).unwrap(),
    );
    let mut buf = vec![0u8; 2 * crate::SECTOR_BYTES as usize];
    disc.read_sectors(0, &mut buf).unwrap();
    assert_eq!(&buf[..], &pcm[..buf.len()]);
    assert!(disc.read_sectors(-1, &mut buf).is_err());
    assert!(disc.read_sectors(crate::MAX_SECTORS, &mut buf).is_err());
}

fn cue_disc_for_sectors() -> (tempfile::TempDir, std::path::PathBuf, Vec<u8>) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let pcm = super::util::tone(0, 150, 440.0);
    let bin = dir.join("disc.bin");
    std::fs::write(&bin, &pcm).unwrap();
    let cue = dir.join("disc.cue");
    std::fs::write(
        &cue,
        "FILE \"disc.bin\" BINARY\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n",
    )
    .unwrap();
    (tmp, cue, pcm)
}
