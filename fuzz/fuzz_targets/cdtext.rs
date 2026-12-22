// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! CD-TEXT packs, as a cue sheet's CDTEXTFILE. An even first byte has each pack's type and
//! checksum put right.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::{File, MemFs};

const CUE: &str = "CDTEXTFILE \"x.cdt\"\nFILE \"a.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n\
TRACK 02 AUDIO\nINDEX 01 00:02:00\n";

fuzz_target!(|data: &[u8]| {
    let Some((&form, rest)) = data.split_first() else {
        return;
    };
    let mut packs = rest.to_vec();
    if form % 2 == 0 {
        for p in packs.chunks_exact_mut(18) {
            p[0] = 0x80 | (p[0] & 0x0f);
            let crc = !p[..16].iter().fold(0u16, |mut c, &v| {
                c ^= u16::from(v) << 8;
                for _ in 0..8 {
                    c = if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 };
                }
                c
            });
            p[16..].copy_from_slice(&crc.to_be_bytes());
        }
    }
    MemFs::default()
        .with("x.cue", File::new(CUE))
        .with("a.bin", File::after(300 * 2352, []))
        .with("x.cdt", File::new(packs))
        .open("x.cue");
});
