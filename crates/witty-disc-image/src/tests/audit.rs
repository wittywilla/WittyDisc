// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Safety checks: a sheet can't reach outside its folder, and hostile audio headers are refused.

use crate::{
    ErrorKind,
    fs::{Fs, StdFs},
    source::{aiff_data, resolve_beside},
};
use std::path::Path;

/// An AIFF or AIFC file with a chunk saying what the audio is.
fn aiff(
    kind: &[u8; 4],
    channels: u16,
    bits: u16,
    rate: [u8; 4],
    compression: &[u8],
    samples: &[u8],
) -> Vec<u8> {
    let mut comm = vec![0u8; 18];
    comm[0..2].copy_from_slice(&channels.to_be_bytes());
    comm[6..8].copy_from_slice(&bits.to_be_bytes());
    comm[8..12].copy_from_slice(&rate);
    comm.extend_from_slice(compression);
    let mut body = kind.to_vec();
    let mut chunk = |name: &[u8; 4], b: &[u8]| {
        body.extend_from_slice(name);
        body.extend_from_slice(&(b.len() as u32).to_be_bytes());
        body.extend_from_slice(b);
        if b.len() % 2 == 1 {
            body.push(0);
        }
    };
    chunk(b"COMM", &comm);
    chunk(b"SSND", &[vec![0u8; 8], samples.to_vec()].concat());
    let mut out = b"FORM".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

const CD_RATE: [u8; 4] = [0x40, 0x0e, 0xac, 0x44];

#[test]
fn aiff_must_be_cd_audio() {
    let samples = vec![0u8; 2352];
    let cases: [(&str, Vec<u8>, bool, bool); 7] = [
        (
            "CD audio",
            aiff(b"AIFF", 2, 16, CD_RATE, b"", &samples),
            true,
            true,
        ),
        (
            "AIFC, uncompressed",
            aiff(b"AIFC", 2, 16, CD_RATE, b"NONE", &samples),
            true,
            true,
        ),
        (
            "AIFC, little-endian",
            aiff(b"AIFC", 2, 16, CD_RATE, b"sowt", &samples),
            true,
            false,
        ),
        (
            "mono",
            aiff(b"AIFF", 1, 16, CD_RATE, b"", &samples),
            false,
            false,
        ),
        (
            "24-bit",
            aiff(b"AIFF", 2, 24, CD_RATE, b"", &samples),
            false,
            false,
        ),
        (
            "48 kHz",
            aiff(b"AIFF", 2, 16, [0x40, 0x0e, 0xbb, 0x80], b"", &samples),
            false,
            false,
        ),
        (
            "compressed",
            aiff(b"AIFC", 2, 16, CD_RATE, b"ima4", &samples),
            false,
            false,
        ),
    ];
    for (name, file, ok, big) in cases {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.aif");
        std::fs::write(&p, &file).unwrap();
        let src = StdFs.open(&p).unwrap();
        let got = aiff_data(src.as_ref(), file.len() as i64, &file[8..12] == b"AIFC");
        if ok {
            match got {
                Ok((off, n, b)) => assert!(
                    b == big && n == samples.len() as i64 && off != 0,
                    "{name}: {off} {n} {b}"
                ),
                Err(e) => panic!("{name}: {e}"),
            }
        } else {
            assert!(
                got.as_ref()
                    .is_err_and(|e| e.kind() == ErrorKind::Unsupported),
                "{name}: {:?}",
                got.err()
            );
        }
    }
    // The samples can come before what they are.
    let mut no_comm = b"FORM\x00\x00\x00\x00AIFFSSND\x00\x00\x00\x10".to_vec();
    no_comm.extend_from_slice(&[0u8; 16]);
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("b.aif");
    std::fs::write(&p, &no_comm).unwrap();
    let src = StdFs.open(&p).unwrap();
    assert!(
        aiff_data(src.as_ref(), no_comm.len() as i64, false).is_err(),
        "a file that doesn't say what its audio is"
    );
}

/// A sheet can name a file through a linked folder, and only its last part used to be looked at:
/// any file the server can read would come out as a track.
#[cfg(unix)]
#[test]
fn sheet_cant_leave_through_a_linked_folder() {
    let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(outside.path().join("secret.bin"), [0u8; 2352]).unwrap();
    if let Err(e) = std::os::unix::fs::symlink(outside.path(), dir.path().join("link")) {
        eprintln!("this system won't make links for this account: {e}");
        return;
    }
    assert!(
        resolve_beside(&StdFs, dir.path(), "link/secret.bin").is_err(),
        "it went through"
    );
    std::fs::write(dir.path().join("own.bin"), [0u8; 2352]).unwrap();
    if let Err(e) = resolve_beside(&StdFs, dir.path(), "own.bin") {
        panic!("a file beside the sheet: {e}");
    }
}

/// A sheet from a rip that was encoded afterwards still says .wav; the folder has .flac.
#[test]
fn resolve_beside_other_sound_extension() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Album.flac"), b"x").unwrap();
    let p = resolve_beside(&StdFs, dir.path(), "Album.wav").unwrap();
    assert_eq!(
        p.file_name().unwrap(),
        "Album.flac",
        "Album.wav beside Album.flac"
    );
    // Not for a file that isn't sound: a sheet's data file stays what it says.
    let err = resolve_beside(&StdFs, dir.path(), "Album.bin").unwrap_err();
    assert!(err.kind() == ErrorKind::Missing, "Album.bin: {err}");
    let err = resolve_beside(&StdFs, dir.path(), "Other.wav").unwrap_err();
    assert!(err.kind() == ErrorKind::Missing, "Other.wav: {err}");
    let _ = Path::new("");
}
