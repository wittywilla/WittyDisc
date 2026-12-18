// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! `tocfile_test.go`, and the helpers it shares with the CCD, NRG and fuzz tests.
//!
//! The `fmt_` helpers are local copies of `wittycd_test.go`'s `tone`, `write`, `wavFile`,
//! `hasWarning` and `makePacks`, behaving exactly as those do.

use crate::{
    Disc, Index, MAX_TRACKS, SECTOR_BYTES, SECTOR_SAMPLES, Stream, cdtext::crc_ccitt,
    error::ErrorKind, fs::StdFs, toc::MAX_TOC_PIECES,
};
use std::{
    f64::consts::PI,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Stereo test audio from sample `start`, `sectors` sectors long.
pub(crate) fn fmt_tone(start: i64, sectors: usize, freq: f64) -> Vec<u8> {
    let mut out = vec![0u8; sectors * SECTOR_BYTES as usize];
    for i in 0..sectors * SECTOR_SAMPLES as usize {
        let at = (start + i as i64) as f64 / 44100.0;
        let l = (9000.0 * (2.0 * PI * freq * at).sin()
            + 3000.0 * (2.0 * PI * freq * 2.5 * at).sin()) as i16;
        let r = (9000.0 * (2.0 * PI * freq * at).cos()) as i16;
        out[i * 4..i * 4 + 2].copy_from_slice(&l.to_le_bytes());
        out[i * 4 + 2..i * 4 + 4].copy_from_slice(&r.to_le_bytes());
    }
    out
}

/// Writes a file into a folder and says where it is.
pub(crate) fn fmt_write(dir: &Path, name: &str, b: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, b).unwrap();
    p
}

/// A WAV file of CD audio.
pub(crate) fn fmt_wav_file(pcm: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&44100u32.to_le_bytes());
    b.extend_from_slice(&(44100u32 * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    b.extend_from_slice(pcm);
    b
}

/// Whether a disc carries a warning with this code.
pub(crate) fn fmt_has_warning(d: &Disc, code: &str) -> bool {
    d.warnings.iter().any(|w| w.code == code)
}

/// CD-TEXT packs of one kind (0x80 and up) holding these strings.
pub(crate) fn fmt_make_packs(kind: u8, strs: &[&str]) -> Vec<u8> {
    let text = format!("{}\0", strs.join("\0"));
    let text = text.as_bytes();
    let mut out = Vec::new();
    let mut seq = 0u8;
    let mut i = 0;
    while i < text.len() {
        let mut p = [0u8; 18];
        p[0] = kind;
        p[2] = seq;
        let n = (text.len() - i).min(12);
        p[4..4 + n].copy_from_slice(&text[i..i + n]);
        let crc = !crc_ccitt(&p[..16]);
        p[16] = (crc >> 8) as u8;
        p[17] = crc as u8;
        out.extend_from_slice(&p);
        seq = seq.wrapping_add(1);
        i += 12;
    }
    out
}

/// Opens an image from the computer's own disks, for its audio.
pub(crate) fn fmt_open(path: &Path) -> crate::Result<Disc> {
    Disc::open_audio(Arc::new(StdFs), path)
}

/// Audio as a raw TOC file expects it: big-endian.
pub(crate) fn swapped(pcm: &[u8]) -> Vec<u8> {
    let mut out = pcm.to_vec();
    for pair in out.chunks_exact_mut(2) {
        pair.swap(0, 1);
    }
    out
}

/// Every sector of the whole disc as laid out, as PCM.
pub(crate) fn whole_disc(d: &Disc) -> Vec<u8> {
    let s = Stream::new(Arc::new(d.clone()), None, 1, false).unwrap();
    let mut got = vec![0u8; s.size() as usize];
    s.read_at(&mut got, 0).unwrap();
    got
}

/// Checks each track's pregap, start and end.
pub(crate) fn check_layout(d: &Disc, want: &[[i64; 3]]) {
    assert_eq!(d.tracks.len(), want.len(), "tracks = {:?}", d.tracks);
    for (tr, w) in d.tracks.iter().zip(want) {
        assert_eq!([tr.pregap, tr.start, tr.end], *w, "track {}", tr.number);
    }
}

pub(crate) const TOC_SHEET: &str = r#"CD_DA // audio only
CATALOG "1234567890123"
CD_TEXT {
  LANGUAGE_MAP {
    0: EN
    1 : 9
  }
  LANGUAGE 0 {
    TITLE "Test \"Quoted\" Pressing"
    PERFORMER "Caf\351"
    SONGWRITER "A Writer"
    COMPOSER "A Composer"
    ARRANGER "An Arranger"
    MESSAGE "A Message"
    DISC_ID "XY12345"
    GENRE "Test Tones"
    TOC_INFO1 { 1, 2, 3 }
    SIZE_INFO { 0, 10, 255 }
  }
  LANGUAGE 1 {
    TITLE "Not This"
  }
}

TRACK AUDIO
COPY
NO PRE_EMPHASIS
TWO_CHANNEL_AUDIO
ISRC "USTST2600001"
CD_TEXT {
  LANGUAGE 0 {
    TITLE "One" PERFORMER "A Sine"
  }
}
FILE "x.bin" 0 00:04:00

TRACK AUDIO
NO COPY
FOUR_CHANNEL_AUDIO
AUDIOFILE "x.bin" 00:04:00 00:02:00
START
AUDIOFILE "x.bin" 00:06:00 88200
INDEX 00:01:00

TRACK AUDIO
PRE_EMPHASIS
PREGAP 00:01:00
FILE "x.bin" 00:08:00
"#;

#[test]
fn open_toc_file() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 800, 440.0);
    fmt_write(dir.path(), "x.bin", &swapped(&pcm));
    let d = fmt_open(&fmt_write(dir.path(), "x.toc", TOC_SHEET.as_bytes())).unwrap();
    assert!(
        d.format == "toc" && d.catalog == "1234567890123" && d.genre == "Test Tones",
        "disc = {d:?}"
    );
    let want = crate::Text {
        title: "Test \"Quoted\" Pressing".into(),
        performer: "Café".into(),
        songwriter: "A Writer".into(),
        composer: "A Composer".into(),
        arranger: "An Arranger".into(),
        message: "A Message".into(),
    };
    assert_eq!(d.text, want);
    check_layout(&d, &[[0, 0, 300], [300, 450, 600], [600, 675, 875]]);
    let (one, two, three) = (&d.tracks[0], &d.tracks[1], &d.tracks[2]);
    assert!(
        one.copy_allowed
            && !one.pre_emphasis
            && !one.four_channel
            && one.isrc == "USTST2600001"
            && one.text.title == "One"
            && one.text.performer == "A Sine",
        "track 1 = {one:?}"
    );
    assert!(!two.copy_allowed && two.four_channel, "track 2 = {two:?}");
    assert_eq!(
        two.indexes,
        vec![Index {
            number: 2,
            lba: 525
        }]
    );
    assert!(three.pre_emphasis, "track 3 = {three:?}");
    assert!(
        !fmt_has_warning(&d, "byte-order"),
        "big-endian is what a raw file in a TOC file should be"
    );
    let got = whole_disc(&d);
    let sb = SECTOR_BYTES as usize;
    let want_pcm = [&pcm[..600 * sb], &vec![0u8; 75 * sb][..], &pcm[600 * sb..]].concat();
    assert!(
        got == want_pcm,
        "the whole-disc stream differs from the image"
    );
}

#[test]
fn toc_file_byte_order() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 400, 440.0);
    let sb = SECTOR_BYTES as usize;

    // SWAP says so, and is believed.
    fmt_write(dir.path(), "le.bin", &pcm);
    let d = fmt_open(&fmt_write(
        dir.path(),
        "s.toc",
        b"CD_DA\nTRACK AUDIO\nFILE \"le.bin\" SWAP 0\n",
    ))
    .unwrap();
    assert!(
        whole_disc(&d) == pcm && !fmt_has_warning(&d, "byte-order"),
        "SWAP should read the file as little-endian"
    );

    // Without it the guess is big-endian, and the audio puts that right.
    let d = fmt_open(&fmt_write(
        dir.path(),
        "g.toc",
        b"CD_DA\nTRACK AUDIO\nFILE \"le.bin\" 0\n",
    ))
    .unwrap();
    assert!(
        whole_disc(&d) == pcm && fmt_has_warning(&d, "byte-order"),
        "a wrong guess at the byte order should be corrected and reported"
    );

    // A WAV file says its own order, and start and length count inside its samples.
    fmt_write(dir.path(), "w.wav", &fmt_wav_file(&pcm));
    let d = fmt_open(&fmt_write(
        dir.path(),
        "w.toc",
        b"TRACK AUDIO\nFILE \"w.wav\" 00:01:00 58800\n",
    ))
    .unwrap();
    assert!(
        whole_disc(&d) == pcm[75 * sb..175 * sb],
        "the WAV's samples differ"
    );

    // A byte offset skips a header in a raw file.
    fmt_write(
        dir.path(),
        "h.bin",
        &[vec![0u8; 1000], swapped(&pcm)].concat(),
    );
    let d = fmt_open(&fmt_write(
        dir.path(),
        "h.toc",
        b"TRACK AUDIO\nFILE \"h.bin\" #1000 0\n",
    ))
    .unwrap();
    assert!(whole_disc(&d) == pcm, "the byte offset was not honoured");
}

/// A start in the sheet's sample counts doesn't have to be on a sector boundary.
#[test]
fn toc_file_sample_positions() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 400, 440.0);
    let sb = SECTOR_BYTES as usize;
    fmt_write(dir.path(), "x.bin", &swapped(&pcm));
    let d = fmt_open(&fmt_write(
        dir.path(),
        "x.toc",
        b"TRACK AUDIO\nFILE \"x.bin\" 100 117600\nSILENCE 588\n",
    ))
    .unwrap();
    check_layout(&d, &[[0, 0, 201]]);
    let got = whole_disc(&d);
    assert!(
        got[..200 * sb] == pcm[400..400 + 200 * sb],
        "a start in samples landed in the wrong place"
    );
    assert!(
        got[200 * sb..] == vec![0u8; sb][..],
        "the silence isn't silent"
    );
}

#[test]
fn toc_file_start_with_length() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 600, 440.0);
    fmt_write(dir.path(), "x.bin", &swapped(&pcm));
    let d = fmt_open(&fmt_write(
        dir.path(),
        "x.toc",
        b"CD_DA\nTRACK AUDIO\nFILE \"x.bin\" 0\nSTART 00:02:00\n",
    ))
    .unwrap();
    check_layout(&d, &[[0, 150, 600]]);
    assert!(
        d.hidden_track,
        "audio before track 1's index 1 is a hidden track"
    );
    assert!(
        whole_disc(&d) == pcm,
        "the pregap should be in the whole-disc stream"
    );
}

#[test]
fn toc_file_data_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 400, 440.0);
    fmt_write(dir.path(), "x.bin", &swapped(&pcm));
    fmt_write(dir.path(), "d.bin", &vec![0x5a; 100 * 2048]);
    fmt_write(dir.path(), "e.bin", &vec![0xa5; 50 * 2336]);
    let sheet = "CD_ROM
TRACK MODE1 RW
DATAFILE \"d.bin\" #0
TRACK MODE1
DATAFILE \"d.bin\" 00:01:00
ZERO MODE1 00:02:00 // post-gap
TRACK AUDIO
SILENCE 00:02:00
START
FILE \"x.bin\" 0
TRACK MODE2_FORM_MIX
DATAFILE \"e.bin\" 116800
";
    let d = fmt_open(&fmt_write(dir.path(), "m.toc", sheet.as_bytes())).unwrap();
    // d.bin is 95.5 sectors of 2144 bytes for the first track, which has subcode.
    check_layout(
        &d,
        &[[0, 0, 96], [96, 96, 321], [321, 471, 871], [871, 871, 921]],
    );
    assert!(
        !d.tracks[0].audio
            && d.tracks[0].mode == "MODE1/2048"
            && d.tracks[2].audio
            && d.tracks[3].mode == "MODE2/2336",
        "tracks = {:?}",
        d.tracks
    );
    assert!(
        fmt_has_warning(&d, "data-track"),
        "warnings = {:?}",
        d.warnings
    );
    let got = whole_disc(&d);
    assert!(
        got == [vec![0u8; 150 * SECTOR_BYTES as usize], pcm].concat(),
        "a data track must not reach the stream"
    );
}

#[test]
fn toc_file_damage() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 300, 440.0);
    fmt_write(dir.path(), "x.bin", &swapped(&pcm));

    // A file shorter than the sheet says.
    let sheet = "TRACK AUDIO
FILE \"x.bin\" 0 00:02:00
TRACK AUDIO
FILE \"x.bin\" 00:02:00 00:10:00
TRACK AUDIO
FILE \"x.bin\" 00:12:00
";
    let d = fmt_open(&fmt_write(dir.path(), "short.toc", sheet.as_bytes())).unwrap();
    check_layout(&d, &[[0, 0, 150], [150, 150, 300]]);
    assert!(
        fmt_has_warning(&d, "truncated"),
        "warnings = {:?}",
        d.warnings
    );

    // Nonsense among good statements costs only itself.
    let sheet = "CD_TEXT { LANGUAGE_MAP { LANGUAGE 7 BROKEN } }
SILENCE 00:01:00
TRACK AUDIO
SILENCE 99:99:99
SILENCE 99999999999999999999
ZERO FISH
INDEX 00:99:00
INDEX notapos
FILE \"x.bin\" 0 123456789012345
FILE \"x.bin\" #99999999999999999999 0
FILE \"x.bin\" #-1 0
FIFO \"/dev/zero\" 00:01:00
FILE \"x.bin\" 0
UNHEARD OF WORDS { WITH { BRACES } }
\"a stray string\"
TRACK
";
    let d = fmt_open(&fmt_write(dir.path(), "odd.toc", sheet.as_bytes())).unwrap();
    assert!(
        d.tracks[0].start == 0 && fmt_has_warning(&d, "bad-lengths") && fmt_has_warning(&d, "fifo"),
        "disc = {d:?}"
    );

    // Nothing usable.
    let nothing: [(&str, &[u8]); 5] = [
        ("empty.toc", b""),
        ("words.toc", b"CD_DA\nthis is not a toc file\n"),
        ("binary.toc", b"\x00\xff\x00\xfe{{{{{\""),
        ("unended.toc", b"CD_TEXT { LANGUAGE 0 { TITLE \"never ends"),
        ("bare.toc", b"TRACK"),
    ];
    for (name, sheet) in nothing {
        let e = fmt_open(&fmt_write(dir.path(), name, sheet)).unwrap_err();
        assert!(e.is(ErrorKind::NotCd), "{name}: err = {e}");
    }
    let e = fmt_open(&fmt_write(dir.path(), "none.toc", b"TRACK AUDIO\n")).unwrap_err();
    assert!(
        e.is(ErrorKind::NotCd),
        "a track with nothing in it: err = {e}"
    );
    assert!(
        fmt_open(&fmt_write(
            dir.path(),
            "gone.toc",
            b"TRACK AUDIO\nFILE \"gone.bin\" 0\n"
        ))
        .is_err(),
        "a file that isn't there should be an error"
    );

    // Only data.
    let e = fmt_open(&fmt_write(
        dir.path(),
        "data.toc",
        b"TRACK MODE1\nDATAFILE \"x.bin\"\n",
    ))
    .unwrap_err();
    assert!(e.is(ErrorKind::NoAudio), "err = {e}");

    // Too many tracks and too many pieces are cut off, not obeyed.
    let many = b"TRACK AUDIO\nSILENCE 00:00:01\n".repeat(300);
    let d = fmt_open(&fmt_write(dir.path(), "many.toc", &many)).unwrap();
    assert!(
        d.tracks.len() as i64 <= MAX_TRACKS,
        "{} tracks",
        d.tracks.len()
    );
    let mut pieces = b"TRACK AUDIO\n".to_vec();
    pieces.extend_from_slice(&b"SILENCE 1\n".repeat(MAX_TOC_PIECES + 50));
    let d = fmt_open(&fmt_write(dir.path(), "pieces.toc", &pieces)).unwrap();
    assert!(
        d.extents.len() <= MAX_TOC_PIECES && fmt_has_warning(&d, "too-many-pieces"),
        "{} extents, warnings = {:?}",
        d.extents.len(),
        d.warnings
    );
}

#[test]
fn toc_file_cant_leave_its_folder() {
    let root = tempfile::tempdir().unwrap();
    let inner = root.path().join("inner");
    std::fs::create_dir(&inner).unwrap();
    fmt_write(
        root.path(),
        "secret.bin",
        &swapped(&fmt_tone(0, 200, 440.0)),
    );
    let absolute = format!("{}/secret.bin", root.path().display());
    for name in [
        "../secret.bin",
        r"..\\secret.bin",
        absolute.as_str(),
        "/etc/passwd",
    ] {
        let sheet = format!("TRACK AUDIO\nFILE \"{name}\" 0\n");
        assert!(
            fmt_open(&fmt_write(&inner, "c.toc", sheet.as_bytes())).is_err(),
            "{name:?} opened a file outside the sheet's folder"
        );
    }
}

#[test]
fn toc_file_renamed_rip() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = fmt_tone(0, 300, 440.0);
    fmt_write(dir.path(), "rip.bin", &swapped(&pcm));
    let d = fmt_open(&fmt_write(
        dir.path(),
        "rip.toc",
        b"TRACK AUDIO\nFILE \"old name.bin\" 0\n",
    ))
    .unwrap();
    assert!(
        whole_disc(&d) == pcm,
        "a sheet's only file should be found under the sheet's name"
    );
}
