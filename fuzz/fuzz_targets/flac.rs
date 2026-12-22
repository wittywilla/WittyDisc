// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A FLAC file of CD audio behind a cue sheet. The `fLaC` mark is put right.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::{File, MemFs};

fuzz_target!(|data: &[u8]| {
    let mut flac = data.to_vec();
    if flac.len() >= 4 {
        flac[..4].copy_from_slice(b"fLaC");
    }
    MemFs::default()
        .with("x.cue", File::new("FILE \"a.flac\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n"))
        .with("a.flac", File::new(flac))
        .open("x.cue");
});
