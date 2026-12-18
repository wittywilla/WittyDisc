// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Ported from fuzz_chd_test.go.
//!
//! These open whatever a deterministic mutator makes of the seeds and read a little of what comes
//! back. All that is asked is that nothing panics, hangs or asks for far too much memory.

use super::chd::{
    ChdImage, LZMA_VECTOR, chd_testdata, chd_tone, chd_write, frames_of, hex_decode, lzma_plain,
    track_line,
};
use crate::{
    Disc, SAMPLE_BYTES, SECTOR_BYTES, Stream,
    chd::{Scratch, open_chd},
    fs::{Src, StdFs},
    lzma::LzmaDecoder,
};
use std::sync::Arc;

/// How many mutations of each seed a fuzz test tries.
const ROUNDS: usize = 1500;

/// A small xorshift, so every run tries the same things.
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

/// A few random changes to a seed: flipped bits, replaced bytes and words, cuts, and growth.
fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut b = seed.to_vec();
    for _ in 0..1 + rng.below(4) {
        if b.is_empty() {
            b.push(rng.next() as u8);
            continue;
        }
        let at = rng.below(b.len());
        match rng.below(7) {
            0 => b[at] ^= 1 << rng.below(8),
            1 => b[at] = rng.next() as u8,
            2 => {
                let word =
                    [0u32, 0xffff_ffff, 0x8000_0000, 1, 0x00ff_ffff][rng.below(5)].to_be_bytes();
                for (i, w) in word.iter().enumerate() {
                    if let Some(x) = b.get_mut(at + i) {
                        *x = *w;
                    }
                }
            }
            3 => b.truncate(at),
            4 => b.extend((0..rng.below(64)).map(|_| rng.next() as u8)),
            5 => {
                // Aim at the header, where the sizes and offsets are.
                let h = rng.below(b.len().min(124));
                b[h] = rng.next() as u8;
            }
            _ => {
                let end = (at + 1 + rng.below(16)).min(b.len());
                for x in &mut b[at..end] {
                    *x = rng.next() as u8;
                }
            }
        }
    }
    b
}

fn seed_file(seeds: &mut Vec<Vec<u8>>, name: &str) {
    if let Ok(b) = std::fs::read(chd_testdata(name)) {
        seeds.push(b);
    }
}

fn chd_seeds() -> Vec<Vec<u8>> {
    let audio = frames_of(&chd_tone(0, 16));
    let mut seeds = vec![
        ChdImage {
            frames: audio.clone(),
            meta: vec![track_line(1, "AUDIO", 16, 0, "NONE", 0)],
            ..Default::default()
        }
        .build(),
        ChdImage {
            frames: audio,
            meta: vec![
                track_line(1, "MODE1_RAW", 4, 2, "VMODE1_RAW", 0),
                track_line(2, "AUDIO", 12, 150, "AUDIO", 8),
            ],
            ..Default::default()
        }
        .build(),
    ];
    for name in [
        "tones_cdlz.chd",
        "tones_cdzl.chd",
        "tones_cdfl.chd",
        "mixed.chd",
    ] {
        seed_file(&mut seeds, name);
    }
    seeds
}

/// Opens and reads one image the way the fuzz body does.
fn try_chd(path: &std::path::Path, b: &[u8]) {
    std::fs::write(path, b).unwrap();
    let Ok(d) = Disc::open(Arc::new(StdFs), path) else {
        return;
    };
    let d = Arc::new(d);
    let Ok(s) = Stream::new(d.clone(), None, 1, false) else {
        return;
    };
    let mut buf = vec![0u8; 20000];
    let _ = s.read_at(&mut buf, 0);
    let _ = s.read_at(&mut buf, s.size() / 2);
    let _ = d.read_graphics(0, 4);
}

#[test]
fn fuzz_chd() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.chd");
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for seed in chd_seeds() {
        try_chd(&path, &seed);
        for _ in 0..ROUNDS {
            try_chd(&path, &mutate(&mut rng, &seed));
        }
    }
}

/// FLAC of CD audio, made with this module's own encoder.
fn flac_of(pcm: &[u8]) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    chd_write(dir.path(), "x.bin", pcm);
    let cue = chd_write(
        dir.path(),
        "x.cue",
        b"FILE \"x.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
    );
    let d = Arc::new(Disc::open(Arc::new(StdFs), &cue).unwrap());
    let s = Stream::new(d, None, 1, false).unwrap();
    let mut out = Vec::new();
    s.write_flac(&mut out, 0).unwrap();
    out
}

#[test]
fn fuzz_flac_source() {
    let pcm = chd_tone(0, 40);
    let sector = SECTOR_BYTES as usize;
    let mut seeds = vec![
        flac_of(&pcm[..4 * sector]),
        flac_of(&pcm[..sector]),
        flac_of(&pcm),
    ];
    seed_file(&mut seeds, "lpc.flac");
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for seed in seeds {
        let mut inputs = vec![seed.clone()];
        inputs.extend((0..ROUNDS).map(|_| mutate(&mut rng, &seed)));
        for b in inputs {
            let size = b.len() as i64;
            let Ok((r, n)) = crate::flac::dec::new_flac_source(Arc::new(b), size) else {
                continue;
            };
            assert!(
                n % SAMPLE_BYTES == 0 && n >= 0 && n <= crate::MAX_SECTORS * SECTOR_BYTES,
                "length {n}"
            );
            let mut buf = vec![0u8; 20000];
            for off in [0, n / 3, n - 100, n / 2, 1] {
                let m = r
                    .read_at(&mut buf, off.max(0) as u64)
                    .unwrap_or_else(|e| panic!("read: {e}"));
                assert!(m <= buf.len(), "read {m}");
            }
        }
    }
}

/// Goes straight to the decompressors: a map's checksum rarely survives a change, so few changed
/// files get this far by the front door.
const CODECS: [u32; 7] = [
    u32::from_be_bytes(*b"cdlz"),
    u32::from_be_bytes(*b"cdzl"),
    u32::from_be_bytes(*b"cdfl"),
    u32::from_be_bytes(*b"zlib"),
    u32::from_be_bytes(*b"lzma"),
    u32::from_be_bytes(*b"flac"),
    u32::from_be_bytes(*b"huff"),
];

#[test]
fn fuzz_chd_hunk() {
    let mut seeds: Vec<(u8, Vec<u8>)> = vec![(0, vec![0, 0, 0])];
    for name in ["tones_cdlz.chd", "tones_cdzl.chd", "tones_cdfl.chd"] {
        let Ok(b) = std::fs::read(chd_testdata(name)) else {
            continue;
        };
        let src: Src = Arc::new(b.clone());
        let Ok(mut c) = open_chd(src, b.len() as i64) else {
            continue;
        };
        if c.hunk_bytes == 0 || c.read_map().is_err() {
            continue;
        }
        let e = c.entries[0];
        for (i, &id) in CODECS.iter().enumerate() {
            if e.kind <= 3
                && id == c.codecs[usize::from(e.kind)]
                && b.len() as u64 >= e.offset + u64::from(e.length)
            {
                seeds.push((
                    i as u8,
                    b[e.offset as usize..(e.offset + u64::from(e.length)) as usize].to_vec(),
                ));
            }
        }
    }
    let mut sc = Scratch::default();
    let mut dst = vec![0u8; (SECTOR_BYTES as usize + 96) * 8];
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for (which, src) in seeds {
        let codec = CODECS[usize::from(which) % CODECS.len()];
        let _ = sc.decompress(codec, &src, &mut dst);
        for _ in 0..ROUNDS {
            let m = mutate(&mut rng, &src);
            // Seeds say which codec by position: a random one now and then tries the rest.
            let codec = if rng.below(4) == 0 {
                CODECS[rng.below(CODECS.len())]
            } else {
                codec
            };
            let _ = sc.decompress(codec, &m, &mut dst);
        }
    }
}

#[test]
fn fuzz_lzma() {
    let seeds: Vec<(u16, u8, u8, u8, Vec<u8>)> = vec![
        (lzma_plain().len() as u16, 3, 0, 2, hex_decode(LZMA_VECTOR)),
        (16, 3, 0, 2, vec![0, 0, 0, 0, 0, 0]),
        (
            100,
            0,
            4,
            4,
            vec![0, 255, 255, 255, 255, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        ),
    ];
    let mut rng = Rng(0xdead_beef_cafe_f00d);
    // One decoder kept between calls, as CHD keeps it.
    let mut z = LzmaDecoder::default();
    for (size, lc, lp, pb, src) in &seeds {
        let mut dst = vec![0u8; usize::from(*size)];
        let _ = z.decode(
            &mut dst,
            src,
            u32::from(*lc),
            u32::from(*lp),
            u32::from(*pb),
        );
    }
    for _ in 0..ROUNDS * 3 {
        let (size, lc, lp, pb, src) = &seeds[rng.below(seeds.len())];
        let src = mutate(&mut rng, src);
        let (lc, lp, pb) = if rng.below(3) == 0 {
            (
                rng.below(10) as u32,
                rng.below(6) as u32,
                rng.below(6) as u32,
            )
        } else {
            (u32::from(*lc), u32::from(*lp), u32::from(*pb))
        };
        let size = if rng.below(3) == 0 {
            rng.below(65536)
        } else {
            usize::from(*size)
        };
        let mut dst = vec![0u8; size];
        let _ = z.decode(&mut dst, &src, lc, lp, pb);
    }
}
