// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Helpers the test files share (wittycd_test.go's tone, write, wavFile, hasWarning, makePacks and
//! fuzz_test.go's exercise), and a small deterministic generator for the fuzz tests. Owner: CORE.
//!
//! Tests use tones generated here. No audio is kept in the repository.
#![allow(dead_code)]

use crate::{
    Disc, Result, SAMPLE_RATE, SECTOR_BYTES, SECTOR_SAMPLES, Stream,
    cdtext::{PACK_BYTES, crc_ccitt},
    fs::StdFs,
};
use std::{
    f64::consts::PI,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Sectors of a continuous tone whose phase carries on from sample `start`, so any join that loses
/// or repeats a sample shows up exactly.
pub(crate) fn tone(start: i64, sectors: i64, freq: f64) -> Vec<u8> {
    let mut out = vec![0u8; (sectors * SECTOR_BYTES) as usize];
    for i in 0..(sectors * SECTOR_SAMPLES) as usize {
        let at = (start + i as i64) as f64 / SAMPLE_RATE as f64;
        let l = (9000.0 * (2.0 * PI * freq * at).sin()
            + 3000.0 * (2.0 * PI * freq * 2.5 * at).sin()) as i16;
        let r = (9000.0 * (2.0 * PI * freq * at).cos()) as i16;
        out[i * 4..i * 4 + 2].copy_from_slice(&l.to_le_bytes());
        out[i * 4 + 2..i * 4 + 4].copy_from_slice(&r.to_le_bytes());
    }
    out
}

/// Writes a file into `dir` and gives its path.
pub(crate) fn write(dir: &Path, name: &str, b: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, b).unwrap();
    p
}

/// Opens an image from the disk.
pub(crate) fn open(path: &Path) -> Result<Disc> {
    Disc::open_audio(Arc::new(StdFs), path)
}

/// Opens an image from the disk, ready to stream.
pub(crate) fn open_arc(path: &Path) -> Arc<Disc> {
    Arc::new(open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
}

/// An empty disc to fill in by hand.
pub(crate) fn empty_disc() -> Disc {
    Disc::new(Arc::new(StdFs), Path::new(""))
}

/// Whether a disc has a warning with this code.
pub(crate) fn has_warning(d: &Disc, code: &str) -> bool {
    d.warnings.iter().any(|w| w.code == code)
}

/// A WAV file of CD audio holding `pcm`.
pub(crate) fn wav_file(pcm: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(44 + pcm.len());
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&(SAMPLE_RATE as u32).to_le_bytes());
    b.extend_from_slice(&(SAMPLE_RATE as u32 * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    b.extend_from_slice(pcm);
    b
}

/// CD-TEXT packs of one kind: the disc's string, then each track's.
pub(crate) fn make_packs(kind: u8, strs: &[&str]) -> Vec<u8> {
    let text = format!("{}\0", strs.join("\0")).into_bytes();
    let mut out = Vec::new();
    for (seq, chunk) in text.chunks(12).enumerate() {
        let mut p = [0u8; PACK_BYTES];
        p[0] = kind;
        p[2] = seq as u8;
        p[4..4 + chunk.len()].copy_from_slice(chunk);
        let crc = !crc_ccitt(&p[..16]);
        p[16..].copy_from_slice(&crc.to_be_bytes());
        out.extend_from_slice(&p);
    }
    out
}

/// The whole of a stream.
pub(crate) fn read_all(s: &Stream) -> Vec<u8> {
    let mut b = vec![0u8; s.size() as usize];
    let n = s.read_at(&mut b, 0).unwrap();
    assert_eq!(n, b.len(), "a whole stream reads whole");
    b
}

/// Reads what an opened disc says it has, the way a player would (fuzz_test.go's exercise).
pub(crate) fn exercise(d: Arc<Disc>) {
    let _ = d.toc().music_brainz_id();
    let _ = d.toc().cddb_id();
    let _ = d.facts();
    let Ok(s) = Stream::new(d.clone(), None, 1, true) else {
        return;
    };
    let mut buf = vec![0u8; 8192];
    for at in [0, 3, s.size() / 2, s.size() - 1, s.size()] {
        if at >= 0 {
            let _ = s.read_at(&mut buf, at);
        }
    }
    let w = s.wav(s.samples() / 2);
    let _ = w.read_at(&mut buf, 0);
    if d.has_graphics {
        let _ = d.read_graphics(0, 4);
    }
}

/// A small xorshift generator: the same numbers on every run.
pub(crate) struct XorShift(u64);

impl XorShift {
    /// A generator from a seed (any but 0).
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    /// The next number.
    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// A number below `n` (0 for 0).
    pub(crate) fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }

    /// Bytes of noise.
    pub(crate) fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// Words worth splicing into a sheet or a pack: what the parsers look for.
const DICTIONARY: &[&[u8]] = &[
    b"FILE ",
    b"TRACK ",
    b"INDEX ",
    b"AUDIO",
    b"MODE1/2352",
    b"CDG",
    b"PREGAP ",
    b"POSTGAP ",
    b"FLAGS PRE",
    b"REM SESSION ",
    b"00:00:00",
    b"99:59:74",
    b"\"",
    b"\n",
    b"\r\n",
    b" ",
    b":",
    b"01",
    b"99",
    b"-1",
    b"\xff\xfe",
    b"\x00",
    b"\t",
    b"\x80",
    b"\x8f",
    b"\x8e",
];

/// One fuzz input: a seed changed in a few places.
pub(crate) fn mutate(rng: &mut XorShift, seed: &[u8], limit: usize) -> Vec<u8> {
    let mut b = seed.to_vec();
    for _ in 0..1 + rng.below(8) {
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
                let n = 1 + rng.below(16.min(b.len() - i));
                b.drain(i..i + n);
            }
            4 => {
                let i = rng.below(b.len() + 1);
                let word = DICTIONARY[rng.below(DICTIONARY.len())];
                b.splice(i..i, word.iter().copied());
            }
            5 if !b.is_empty() => {
                // Repeat a piece.
                let i = rng.below(b.len());
                let n = 1 + rng.below(64.min(b.len() - i));
                let piece = b[i..i + n].to_vec();
                let at = rng.below(b.len() + 1);
                b.splice(at..at, piece);
            }
            _ => {
                let n = rng.below(b.len() + 1);
                b.truncate(n);
            }
        }
    }
    b.truncate(limit);
    b
}
