// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A Nero image. The first byte says what the rest is: the chunks that follow the sectors (0 with
//! the new footer, 1 with the old one), or a whole small file (2).

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::{File, MemFs};

const SECTORS: u64 = 950 * 2352;

fuzz_target!(|data: &[u8]| {
    let Some((&form, rest)) = data.split_first() else {
        return;
    };
    let mut tail = rest.to_vec();
    let file = match form % 3 {
        0 => {
            tail.extend_from_slice(b"NER5");
            tail.extend_from_slice(&SECTORS.to_be_bytes());
            File::after(SECTORS, tail)
        }
        1 => {
            tail.extend_from_slice(b"NERO");
            tail.extend_from_slice(&(SECTORS as u32).to_be_bytes());
            File::after(SECTORS, tail)
        }
        _ => File::new(tail),
    };
    MemFs::default().with("x.nrg", file).open("x.nrg");
});
