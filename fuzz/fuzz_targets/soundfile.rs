// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A WAV or AIFF file behind a cue sheet: the first byte says which, and the container's marks are
//! put right.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::{File, MemFs};

fuzz_target!(|data: &[u8]| {
    let Some((&form, rest)) = data.split_first() else {
        return;
    };
    let (name, magic, kind): (&str, &[u8], &[u8]) = match form % 3 {
        0 => ("a.wav", b"RIFF", b"WAVE"),
        1 => ("a.aiff", b"FORM", b"AIFF"),
        _ => ("a.aifc", b"FORM", b"AIFC"),
    };
    let mut b = rest.to_vec();
    if b.len() >= 12 {
        b[..4].copy_from_slice(magic);
        b[8..12].copy_from_slice(kind);
    }
    let cue = format!("FILE \"{name}\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n");
    MemFs::default()
        .with("x.cue", File::new(cue))
        .with(name, File::new(b))
        .open("x.cue");
});
