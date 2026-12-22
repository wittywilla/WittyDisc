// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A cue sheet, beside the files it may name.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::{File, MemFs};

fuzz_target!(|data: &[u8]| {
    MemFs::default()
        .with("x.cue", File::new(data))
        .with("a.bin", File::after(600 * 2352, []))
        .with("a.wav", File::new(include_bytes!("../seeds/soundfile/wav")[1..].to_vec()))
        .with("a.flac", File::new(include_bytes!("../seeds/flac/tone").to_vec()))
        .with("x.cdt", File::new(include_bytes!("../seeds/cdtext/packs")[1..].to_vec()))
        .open("x.cue");
});
