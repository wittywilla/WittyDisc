// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! An MDS descriptor beside its MDF image. The first byte is 0 to have the signature put right.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::{File, MemFs};

fuzz_target!(|data: &[u8]| {
    let Some((&form, rest)) = data.split_first() else {
        return;
    };
    let mut sheet = rest.to_vec();
    if form % 8 != 1 && sheet.len() >= 16 {
        sheet[..16].copy_from_slice(b"MEDIA DESCRIPTOR");
    }
    MemFs::default()
        .with("x.mds", File::new(sheet))
        .with("x.mdf", File::after(900 * 2352, []))
        .open("x.mds");
});
