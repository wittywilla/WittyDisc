// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A CHD image, two ways. With an even first byte the rest is the file (its signature put right,
//! and zeros after it, so that an offset a little past the end still reads). With an odd one the
//! rest is compressed hunks, and the header, track list and map (with its checksum) are built round
//! them, so that the fuzzer reaches the decompressors.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::{File, MemFs};

const FRAME: usize = 2448;
const CODECS: [&[u8; 4]; 7] = [b"cdlz", b"cdzl", b"cdfl", b"zlib", b"lzma", b"flac", b"huff"];

fuzz_target!(|data: &[u8]| {
    let Some((&form, rest)) = data.split_first() else {
        return;
    };
    let file = if form % 2 == 0 {
        let mut b = rest.to_vec();
        if b.len() >= 16 {
            b[..8].copy_from_slice(b"MComprHD");
            b[8..12].copy_from_slice(&124u32.to_be_bytes());
            b[12..16].copy_from_slice(&5u32.to_be_bytes());
        }
        b.resize(b.len() + (64 << 10), 0);
        b
    } else {
        let Some(b) = built(rest) else { return };
        b
    };
    MemFs::default().with("x.chd", File::new(file)).open("x.chd");
});

/// Input: frames in a hunk, then for each hunk its codec, its length (u16) and its bytes.
fn built(data: &[u8]) -> Option<Vec<u8>> {
    let (&frames, mut rest) = data.split_first()?;
    let frames = usize::from(frames % 8) + 1;
    let mut hunks: Vec<(u8, &[u8])> = Vec::new();
    while hunks.len() < 16 && rest.len() >= 3 {
        let n = usize::from(u16::from_be_bytes([rest[1], rest[2]])).min(rest.len() - 3);
        hunks.push((rest[0] % 5, &rest[3..3 + n]));
        rest = &rest[3 + n..];
    }
    if hunks.is_empty() {
        return None;
    }
    // A CHD names four codecs; the first byte of the codec numbers picks which four of the seven.
    let shift = usize::from(data[0] >> 3) % CODECS.len();

    let mut out = vec![0u8; 124];
    out[..8].copy_from_slice(b"MComprHD");
    out[8..12].copy_from_slice(&124u32.to_be_bytes());
    out[12..16].copy_from_slice(&5u32.to_be_bytes());
    for i in 0..4 {
        out[16 + i * 4..20 + i * 4].copy_from_slice(CODECS[(shift + i) % CODECS.len()]);
    }
    let logical = (hunks.len() * frames * FRAME) as u64;
    out[32..40].copy_from_slice(&logical.to_be_bytes());
    out[56..60].copy_from_slice(&((frames * FRAME) as u32).to_be_bytes());
    out[60..64].copy_from_slice(&(FRAME as u32).to_be_bytes());

    let meta_at = out.len() as u64;
    out[48..56].copy_from_slice(&meta_at.to_be_bytes());
    let line = format!(
        "TRACK:1 TYPE:AUDIO SUBTYPE:NONE FRAMES:{} PREGAP:0 PGTYPE:NONE PGSUB:NONE POSTGAP:0\0",
        hunks.len() * frames
    );
    out.extend_from_slice(b"CHT2");
    out.extend_from_slice(&(line.len() as u32 | 1 << 24).to_be_bytes());
    out.extend_from_slice(&0u64.to_be_bytes());
    out.extend_from_slice(line.as_bytes());

    let first = out.len() as u64;
    for (_, h) in &hunks {
        out.extend_from_slice(h);
    }

    // The map: the code for the types (16 symbols of 4 bits each, so a symbol is its own code),
    // each hunk's type, then each hunk's length and checksum.
    let mut bits = Bits::default();
    for _ in 0..16 {
        bits.put(4, 4);
    }
    for &(kind, _) in &hunks {
        // 0..=3 are the codecs, 4 is stored as it is.
        bits.put(u32::from(kind), 4);
    }
    let (mut check, mut at) = (0xffffu16, first);
    for &(kind, h) in &hunks {
        let length = if kind == 4 {
            bits.put(0, 16);
            (frames * FRAME) as u32
        } else {
            bits.put(h.len() as u32, 24);
            bits.put(0, 16);
            h.len() as u32
        };
        let mut line = [0u8; 12];
        line[0] = kind;
        line[1..4].copy_from_slice(&length.to_be_bytes()[1..]);
        line[4..6].copy_from_slice(&((at >> 32) as u16).to_be_bytes());
        line[6..10].copy_from_slice(&(at as u32).to_be_bytes());
        check = crc16(check, &line);
        at += u64::from(length);
    }
    let map = bits.done();
    let map_at = out.len() as u64;
    out[40..48].copy_from_slice(&map_at.to_be_bytes());
    out.extend_from_slice(&(map.len() as u32).to_be_bytes());
    out.extend_from_slice(&first.to_be_bytes()[2..]);
    out.extend_from_slice(&check.to_be_bytes());
    out.extend_from_slice(&[24, 32, 32, 0]);
    out.extend_from_slice(&map);
    Some(out)
}

#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    used: u32,
}

impl Bits {
    fn put(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            if self.used.is_multiple_of(8) {
                self.out.push(0);
            }
            if let Some(last) = self.out.last_mut() {
                *last |= ((v >> i & 1) as u8) << (7 - self.used % 8);
            }
            self.used += 1;
        }
    }

    fn done(self) -> Vec<u8> {
        self.out
    }
}

/// CRC-16 with polynomial 0x1021, as CHD checks its map with.
fn crc16(mut c: u16, b: &[u8]) -> u16 {
    for &v in b {
        c ^= u16::from(v) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 };
        }
    }
    c
}
