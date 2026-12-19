// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Mutated CloneCD, Nero, cdrdao and descriptor images.
//!
//! Each target opens whatever the mutator writes and reads a little of what comes back, next to a
//! small file for it to find. All that is asked is that nothing panics, hangs or asks for more
//! memory than a sheet can justify. The seed corpus runs first, then deterministic pseudo-random
//! mutations of it.

use super::{
    ccd::ccd_entry_text,
    images::{MdsTrack, mds},
    nrg::{NrgBuilder, NrgCueEntry, ce, cues, cuex, dao, dt},
    tocfile::{TOC_SHEET, fmt_make_packs, fmt_write},
};
use crate::{Disc, SECTOR_BYTES, SESSION_GAP, Stream, USER_DATA_BYTES, fs::StdFs};
use std::{path::Path, sync::Arc};

/// A small xorshift, so the mutations are the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// A few changes to a seed: flipped, replaced, inserted and removed bytes, a cut or a doubled part.
fn mutate(seed: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut b = seed.to_vec();
    for _ in 0..1 + rng.below(4) {
        match rng.below(7) {
            0 if !b.is_empty() => {
                let i = rng.below(b.len());
                b[i] ^= 1 << rng.below(8);
            }
            1 if !b.is_empty() => {
                let i = rng.below(b.len());
                b[i] = rng.next() as u8;
            }
            2 => {
                let i = rng.below(b.len() + 1);
                b.insert(i, rng.next() as u8);
            }
            3 if !b.is_empty() => {
                let i = rng.below(b.len());
                b.remove(i);
            }
            4 if !b.is_empty() => {
                let n = rng.below(b.len());
                b.truncate(n);
            }
            5 if !b.is_empty() => {
                // Digits and separators are what sheets are made of.
                let i = rng.below(b.len());
                b[i] = *b"0123456789:#\"{}, \n-9"
                    .get(rng.below(20))
                    .unwrap_or(&b'0');
            }
            6 if b.len() > 2 => {
                let from = rng.below(b.len() - 1);
                let to = from + 1 + rng.below((b.len() - from).min(64));
                let part = b[from..to].to_vec();
                let at = rng.below(b.len() + 1);
                b.splice(at..at, part);
            }
            _ => {}
        }
    }
    b
}

/// The sibling file: short enough to be quick, and not all one value. It ends part way through a
/// sector, as a damaged file may.
fn fuzz_sectors() -> Vec<u8> {
    (0..40 * SECTOR_BYTES as usize + 123)
        .map(|i| (i.wrapping_mul(7) + (i >> 8)) as u8)
        .collect()
}

fn fuzz_open(path: &Path) {
    let Ok(d) = Disc::open(Arc::new(StdFs), path) else {
        return;
    };
    if let Some(t) = d.tracks.iter().find(|t| !t.audio).cloned() {
        let mut b = vec![0u8; 2 * USER_DATA_BYTES];
        for lba in [t.pregap, t.start, (t.start + t.end) / 2, t.end - 2, t.end] {
            let _ = d.read_user_data(lba, &mut b);
        }
    }
    if d.audio_tracks().is_empty() {
        return;
    }
    d.toc();
    d.duration_sec();
    let d = Arc::new(d);
    let Ok(s) = Stream::new(d.clone(), None, 1, false) else {
        return;
    };
    let mut buf = vec![0u8; 3 * SECTOR_BYTES as usize];
    let _ = s.read_at(&mut buf, 0);
    let _ = s.read_at(&mut buf, s.size() / 2 + 1);
    let tail = (s.size() - buf.len() as i64).max(0);
    let _ = s.read_at(&mut buf, tail);
    let _ = d.read_graphics(0, 4);
    if let Some(first) = d.audio_tracks().first() {
        if let Ok(one) = Stream::new(d.clone(), Some(&[first.number]), 1, true) {
            let _ = one.read_at(&mut buf[..SECTOR_BYTES as usize], 0);
        }
    }
}

/// Runs the seeds, then `rounds` mutations of them, each written as `name` next to `sibling`.
fn fuzz(seeds: &[Vec<u8>], max_len: usize, name: &str, sibling: Option<&str>, rounds: usize) {
    let dir = tempfile::tempdir().unwrap();
    if let Some(s) = sibling {
        fmt_write(dir.path(), s, &fuzz_sectors());
    }
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut inputs: Vec<Vec<u8>> = seeds.to_vec();
    for i in 0..rounds {
        inputs.push(mutate(&seeds[i % seeds.len()], &mut rng));
    }
    for b in inputs {
        if b.len() > max_len {
            continue;
        }
        let p = fmt_write(dir.path(), name, &b);
        fuzz_open(&p);
    }
}

#[test]
fn fuzz_toc_file() {
    let seeds: Vec<Vec<u8>> = vec![
        TOC_SHEET.as_bytes().to_vec(),
        b"TRACK AUDIO\nFILE \"x.bin\" 0\n".to_vec(),
        b"CD_ROM\nTRACK MODE1 RW\nDATAFILE \"x.bin\" #16 00:00:10\nZERO MODE1 00:02:00\nTRACK AUDIO SWAP\nPREGAP 0:2:0\nFILE \"x.bin\" SWAP #4 588 1176\nINDEX 00:00:01\n".to_vec(),
        b"TRACK AUDIO\nSTART 99:59:74\nSILENCE 26460000\nFIFO \"x.bin\" 1\n".to_vec(),
        b"CD_TEXT{LANGUAGE 0{TITLE\"\\101\\\"\"GENRE{1,2}}}".to_vec(),
    ];
    fuzz(&seeds, 1 << 16, "x.toc", Some("x.bin"), 1500);
}

#[test]
fn fuzz_ccd() {
    let e = ccd_entry_text;
    let seeds: Vec<Vec<u8>> = vec![
        (e(0, 1, 1, 0, 0) + &e(1, 1, 2, 4, 20) + &e(2, 1, 0xa2, 0, 40)).into_bytes(),
        ("[Disc]\nCatalog=123\nDataTracksScrambled=1\n".to_string()
            + &e(0, 1, 1, 0, 0)
            + &e(1, 1, 0xa2, 0, 20)
            + &e(2, 2, 2, 0, 20 + SESSION_GAP)
            + &e(3, 2, 0xa2, 0, 40 + SESSION_GAP)
            + "[TRACK 2]\nMODE=2\nINDEX 0=11410\nINDEX 1=11420\nINDEX 2=11425\n")
            .into_bytes(),
        b"[Entry 0]\nPoint=0x01\nPMin=0\nPSec=2\nPFrame=0\n[CDText]\nEntries=1\nEntry 0=80 00 00 00 41 41 41 41 41 41 41 41 41 41 41 41\n"
            .to_vec(),
    ];
    fuzz(&seeds, 1 << 16, "x.ccd", Some("x.img"), 1500);
}

#[test]
fn fuzz_nrg() {
    let sectors = fuzz_sectors();
    let pcm = sectors[..4 * SECTOR_BYTES as usize].to_vec();
    let lim = pcm.len() as i64;
    let sb = SECTOR_BYTES;
    let mut d = NrgBuilder::new(pcm.clone());
    let entries: [NrgCueEntry; 6] = [
        ce(0x01, 0, 0, -150),
        ce(0x01, 1, 0, -150),
        ce(0x01, 1, 1, 0),
        ce(0x11, 2, 0, 1),
        ce(0x11, 2, 1, 2),
        ce(0x01, 0xaa, 1, 4),
    ];
    d.chunk("CUEX", &cuex(&entries));
    d.chunk(
        "DAOX",
        &dao(
            true,
            "1234567890123",
            1,
            2,
            &[
                dt("USTST2600001", 2352, 7, 0, 0, sb),
                dt("", 2352, 7, sb, 2 * sb, lim),
            ],
        ),
    );
    d.chunk("CDTX", &fmt_make_packs(0x80, &["T", "A", "B"]))
        .chunk("SINF", &[0, 0, 0, 2]);
    let mut v1 = NrgBuilder::new(pcm.clone());
    v1.v1 = true;
    v1.chunk("CUES", &cues(&[ce(0x01, 1, 1, 0), ce(0x01, 0xaa, 1, 4)]));
    v1.chunk("DAOI", &dao(false, "", 1, 1, &[dt("", 2352, 7, 0, 0, lim)]));
    let mut etn = NrgBuilder::new(pcm);
    etn.chunk("ETN2", &[0u8; 32])
        .chunk("ETNF", &[0u8; 20])
        .chunk("TINF", &[0u8; 12]);
    let seeds = vec![d.bytes(), v1.bytes(), etn.bytes()];
    fuzz(&seeds, 1 << 18, "x.nrg", None, 1500);
}

#[test]
fn fuzz_mds() {
    let sb = SECTOR_BYTES as u16;
    let cd = mds(
        0x01,
        40,
        &[
            MdsTrack {
                mode: 0xa9,
                point: 1,
                stored: sb,
                sub: false,
                start: 0,
                offset: 0,
                extra: Some((150, 20)),
            },
            MdsTrack {
                mode: 0xaa,
                point: 2,
                stored: sb,
                sub: false,
                start: 25,
                offset: 20 * sb as u64,
                extra: Some((5, 15)),
            },
        ],
    );
    let dvd = mds(
        0x10,
        20,
        &[MdsTrack {
            mode: 0x02,
            point: 1,
            stored: 2048,
            sub: false,
            start: 0,
            offset: 0,
            extra: None,
        }],
    );
    let sub = mds(
        0x02,
        0,
        &[MdsTrack {
            mode: 0xa9,
            point: 1,
            stored: sb + 96,
            sub: true,
            start: 0,
            offset: 0,
            extra: Some((0, 10)),
        }],
    );
    fuzz(&[cd, dvd, sub], 1 << 16, "x.mds", Some("x.mdf"), 1500);
}
