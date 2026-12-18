// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! fuzz_test.go. Sheets and CD-TEXT are whatever is in someone's folder, so no input may crash
//! them. Each test runs Go's seeds and then deterministic mutations of them.

use super::util::*;
use crate::{SECTOR_BYTES, Track, sheet_files};
use std::sync::Arc;

#[test]
fn fuzz_cue() {
    let seeds: Vec<Vec<u8>> = vec![
        b"FILE \"a.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n".to_vec(),
        b"REM SESSION 02\nFILE \"a.bin\" BINARY\nTRACK 01 MODE1/2352\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nPREGAP 00:02:00\nINDEX 00 00:01:00\nINDEX 01 00:02:00\nINDEX 02 00:03:00\nPOSTGAP 99:00:00\n".to_vec(),
        b"FILE \"a.bin\" MOTOROLA\nTRACK 99 CDG\nFLAGS PRE DCP 4CH\nISRC x\nINDEX 01 99:59:74\nFILE \"../../etc/passwd\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n".to_vec(),
        b"\xff\xfeT\x00R\x00A\x00C\x00K\x00".to_vec(),
        b"TRACK 01 AUDIO\nINDEX 01 00:00:00\nFILE \"a.wav\" WAVE\nINDEX 00 00:00:10\n".to_vec(),
        [b"FILE \"a.bin\" BINARY\n".to_vec(), vec![0u8; 64]].concat(),
    ];
    let dir = tempfile::tempdir().unwrap();
    let pcm: Vec<u8> = (0..200 * SECTOR_BYTES as usize)
        .map(|i| (i * 7) as u8)
        .collect();
    write(dir.path(), "a.bin", &pcm);
    let mut rng = XorShift::new(0x5eed_c0e);
    let mut cases = seeds.clone();
    for _ in 0..2000 {
        let seed = &seeds[rng.below(seeds.len())];
        cases.push(mutate(&mut rng, seed, 4096));
    }
    for b in cases {
        let p = write(dir.path(), "x.cue", &b);
        let _ = sheet_files(&crate::fs::StdFs, &p);
        if let Ok(d) = open(&p) {
            exercise(Arc::new(d));
        }
    }
}

#[test]
fn fuzz_cd_text() {
    let seeds: Vec<Vec<u8>> = vec![
        make_packs(0x80, &["Title", "One", "Two"]),
        [
            make_packs(0x81, &["A", "\t", "B"]),
            make_packs(0x8e, &["1234567890123", "USTST2600001"]),
        ]
        .concat(),
        [vec![0u8; 4], make_packs(0x80, &["x"])].concat(),
    ];
    let mut rng = XorShift::new(0xcd7e_47);
    let mut cases = seeds.clone();
    for _ in 0..5000 {
        let seed = &seeds[rng.below(seeds.len())];
        cases.push(mutate(&mut rng, seed, 1 << 16));
    }
    for b in cases {
        let mut d = empty_disc();
        d.tracks = vec![
            Track {
                number: 1,
                ..Track::default()
            },
            Track {
                number: 2,
                ..Track::default()
            },
        ];
        d.parse_cd_text(&b);
    }
}

#[test]
fn fuzz_raw_image() {
    let seeds: Vec<Vec<u8>> = vec![vec![0u8; 80 * SECTOR_BYTES as usize], tone(0, 80, 440.0)];
    let dir = tempfile::tempdir().unwrap();
    let mut rng = XorShift::new(0x4a3_1a6e);
    let mut cases = seeds.clone();
    for _ in 0..300 {
        let seed = &seeds[rng.below(seeds.len())];
        let mut b = mutate(&mut rng, seed, 1 << 20);
        // Keep most at a whole number of sectors, which is what gets past the first check.
        if rng.below(4) != 0 {
            b.resize(b.len() / SECTOR_BYTES as usize * SECTOR_BYTES as usize, 0);
        }
        cases.push(b);
    }
    for b in cases {
        let p = write(dir.path(), "x.iso", &b);
        if let Ok(d) = open(&p) {
            exercise(Arc::new(d));
        }
    }
}
