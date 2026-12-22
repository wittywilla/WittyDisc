// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A CloneCD sheet, beside its image and subchannel files.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::{File, MemFs};

fuzz_target!(|data: &[u8]| {
    MemFs::default()
        .with("x.ccd", File::new(data))
        .with("x.img", File::after(900 * 2352, []))
        .with("x.sub", File::after(900 * 96, []))
        .open("x.ccd");
});
